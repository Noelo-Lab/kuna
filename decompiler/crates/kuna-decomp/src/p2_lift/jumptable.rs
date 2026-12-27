//! Port of `decompiler/cpp/jumptable.{cc,hh}` (W3, item `w3-ir-jumptable`):
//! jump-table (switch) recovery.
//!
//! This is a faithful transcription of upstream's switch-recovery machinery
//! against the W3 IR surface (slotmap arenas mediated by [`Funcdata`], ADR
//! 0001).  The structurally-complete parts are ported and tested directly:
//!
//!   - [`LoadTable`] (incl. `collapseTable` and `encode`/`decode`),
//!   - [`PcodeOpNode`] (the data-flow edge from `expression.hh`),
//!   - [`PathMeld`] (the path-intersection container: `set`/`append`/`meld`/
//!     `meldOps`/`internalIntersect`/`truncatePaths`/`markPaths`/`getEarliestOp`/
//!     `isLoadInPath`),
//!   - [`GuardRecord`] static logic (`oneOffMatch`, `quasiCopy`, `valueMatch`),
//!   - the [`JumpValues`] iterator family ([`JumpValuesRange`],
//!     [`JumpValuesRangeDefault`]),
//!   - [`JumpModelTrivial`] and the [`JumpModel`] trait surface,
//!   - the [`JumpBasic`] pure static helpers (`isprune`, `ispoint`, `getStride`,
//!     `getMaxValue`, `duplicateVarnodes`, `findDeterminingVarnodes`),
//!   - [`JumpTable`] bookkeeping (`IndexPair`, `switchOver`, `trivialSwitchOver`,
//!     `block2Position`, `isReachable`, the `sanityCheck` control logic, the
//!     two-phase `recoverAddresses`/`matchModel`/`recoverLabels` driver,
//!     `encode`/`decode`).
//!
//! ## Genuinely-absent dependencies (boundary-noted; see structured losses)
//!
//! Several pieces depend on subsystems that are not yet ported.  Per the W3
//! task rule (*"Where SSA/heritage context (W5) is genuinely required: faithful
//! algorithm port against the existing IR surface, explicit Err boundary notes +
//! losses for the unreachable-now paths"*) these surfaces are present as method
//! shells that return a precise `Err`, and are recorded as losses:
//!
//!   - **`CircleRange`** — extracted to `kuna-num` per its lib doc but *not yet
//!     implemented anywhere*.  [`GuardRecord`] needs it as its `range` member,
//!     and `calcRange`/`analyzeGuards`/`pullBack` are built on its
//!     `pullBack`/`intersect`/`contains`/`getNext` API.  Modeled here as a
//!     local placeholder [`CircleRange`] carrying only the fields the *ported*
//!     code constructs; the value-set operators are `// STUB(W5)` shells.
//!   - **`EmulateFunction`/`EmulatePcodeOp`** — emulation over the syntax tree
//!     (LOSS-023: `EmulatePcodeOp` deferred to this wave but needs `glb->userops`
//!     and `glb->loader`, which are W4 [`Architecture`] slices not in the ArchContext);
//!     `buildAddresses`/`emulatePath`/`trialNorm` are `// STUB(W4)` shells.
//!   - **`MemoryImage`/loader reads** — `backup2Switch`/`findNormalized`/
//!     `sanityCheck` read the LoadImage (`glb->loader`), W4.
//!   - **`TypeOp::recoverInputBinary`/`recoverInputUnary`** — `backup2Switch`
//!     reverse emulation, W6 (`typeop`).
//!   - **block-graph SSA helpers** — `BlockBasic::findMultiequal`,
//!     `liftVerifyUnroll`, `noInterveningStatement`, `FlowBlock::getImmedDom`,
//!     `Funcdata::pushBranch`, the `Override`/restart machinery, and
//!     `DynamicHash` are W5/structuring/W4.
//!   - **`JumpAssisted`** — the `jumpassist` model is entirely W4
//!     (`pcodeinjectlib`/`userops`/`ExecutablePcode`); ported as a shell.
//!   - **arch config** — `switch_modulo_bound`, `funcptr_align`,
//!     `max_jumptable_size` are W4 [`Architecture`] fields not in the ArchContext.
//!
//! Integer semantics follow ADR 0003 (`uintb -> u64`, `intb -> i64`, explicit
//! wrapping); containers follow ADR 0002 (`BTreeSet` for the override address
//! set, transcribing the `set<Address>` order).

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::{calc_mask, coveringmask, count_leading_zeros, mostsigbit_set, Address};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::marshal::{
    AttributeId, Decoder, ElementId, Encoder, ATTRIB_FORMAT, ATTRIB_SIZE,
};
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, uint4, uint8, uintb, Wrap};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::loadimage::section_flags;

use crate::block::{block_get_start, BlockKind};
use crate::funcdata::Funcdata;
use crate::kuna_emulatefunction::EmulateFunction;
use crate::p2_lift::kuna_switchspeculate::Speculation;
use crate::context::{BlockId, OpId, VarnodeId};

// ---------------------------------------------------------------------------
// Marshaling identifiers (jumptable.cc:24-33)
// ---------------------------------------------------------------------------

/// Marshaling attribute "label" (C++ `ATTRIB_LABEL`, `jumptable.cc:24`).
pub const ATTRIB_LABEL: AttributeId = AttributeId::new("label", 131);
/// Marshaling attribute "num" (C++ `ATTRIB_NUM`, `jumptable.cc:25`).
pub const ATTRIB_NUM: AttributeId = AttributeId::new("num", 132);

/// Marshaling element \<basicoverride> (C++ `ELEM_BASICOVERRIDE`).
pub const ELEM_BASICOVERRIDE: ElementId = ElementId::new("basicoverride", 211);
/// Marshaling element \<dest> (C++ `ELEM_DEST`).
pub const ELEM_DEST: ElementId = ElementId::new("dest", 212);
/// Marshaling element \<jumptable> (C++ `ELEM_JUMPTABLE`).
pub const ELEM_JUMPTABLE: ElementId = ElementId::new("jumptable", 213);
/// Marshaling element \<loadtable> (C++ `ELEM_LOADTABLE`).
pub const ELEM_LOADTABLE: ElementId = ElementId::new("loadtable", 214);
/// Marshaling element \<normaddr> (C++ `ELEM_NORMADDR`).
pub const ELEM_NORMADDR: ElementId = ElementId::new("normaddr", 215);
/// Marshaling element \<normhash> (C++ `ELEM_NORMHASH`).
pub const ELEM_NORMHASH: ElementId = ElementId::new("normhash", 216);
/// Marshaling element \<startval> (C++ `ELEM_STARTVAL`).
pub const ELEM_STARTVAL: ElementId = ElementId::new("startval", 217);

/// Jump-table label reserved to indicate \e no \e label
/// (C++ `JumpValues::NO_LABEL`, `jumptable.cc:35`).
pub const NO_LABEL: uint8 = 0xBAD1ABE1BAD1ABE1;

// ---------------------------------------------------------------------------
// CircleRange (now the real port — rangeutil.rs, item w6-s5-rangeutil)
// ---------------------------------------------------------------------------

// `CircleRange` is the circular value-set domain that `GuardRecord`/the
// jump-table normalization analysis are built on.  It used to be a local
// placeholder here (only the constructor/accessor surface, value-set operators
// were `Err` shells); w6-s5-rangeutil ports it completely, so it is now
// re-exported from [`crate::rangeutil`].  The faithful API names differ
// slightly from the old shims: `new_value`/`new`/`new_bool` (vs the old
// `from_value`/`from_range`/`from_bool`) and `contains_val`/`get_next`/
// `intersect` return plain values rather than the old `KunaResult` shells.
pub use crate::rangeutil::CircleRange;

// ---------------------------------------------------------------------------
// PcodeOpNode (expression.hh:28 -- a data-flow edge)
// ---------------------------------------------------------------------------

/// An edge in a data-flow path or graph (C++ `PcodeOpNode`, `expression.hh:28`).
///
/// A minimal node for traversing expressions in the data-flow.  `expression.hh`
/// is W5; only this 2-field edge is needed by jumptable's path enumeration, so
/// it is transcribed locally with the IR keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcodeOpNode {
    /// The p-code end-point of the edge (C++ `PcodeOpNode::op`).
    pub op: OpId,
    /// Slot indicating the input Varnode end-point of the edge
    /// (C++ `PcodeOpNode::slot`).
    pub slot: int4,
}

impl PcodeOpNode {
    /// Construct an edge (C++ `PcodeOpNode(PcodeOp *o,int4 s)`).
    pub fn new(op: OpId, slot: int4) -> PcodeOpNode {
        PcodeOpNode { op, slot }
    }
}

// ---------------------------------------------------------------------------
// LoadTable (jumptable.hh:50, jumptable.cc:38-112)
// ---------------------------------------------------------------------------

/// A description where and how data was loaded from memory
/// (C++ `LoadTable`, `jumptable.hh:50`).
///
/// A generic table description: starting address of the table, the size of an
/// entry, and number of entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadTable {
    /// Starting address of table (C++ `LoadTable::addr`).
    pub addr: Address,
    /// Size of table entry (C++ `LoadTable::size`).
    pub size: int4,
    /// Number of entries in table (C++ `LoadTable::num`).
    pub num: int4,
}

impl LoadTable {
    /// Construct a single-entry table (C++ `LoadTable(const Address &ad,int4 sz)`).
    pub fn single(addr: Address, size: int4) -> LoadTable {
        LoadTable { addr, size, num: 1 }
    }

    /// Construct a full table (C++ `LoadTable(const Address &ad,int4 sz,int4 nm)`).
    pub fn full(addr: Address, size: int4, num: int4) -> LoadTable {
        LoadTable { addr, size, num }
    }

    /// Encode a description of \b this as a \<loadtable> element
    /// (C++ `LoadTable::encode`, `jumptable.cc:38`).
    pub fn encode(&self, encoder: &mut dyn Encoder) -> KunaResult<()> {
        encoder.open_element(&ELEM_LOADTABLE);
        encoder.write_signed_integer(&ATTRIB_SIZE, self.size as i64);
        encoder.write_signed_integer(&ATTRIB_NUM, self.num as i64);
        self.addr.encode(encoder)?;
        encoder.close_element(&ELEM_LOADTABLE);
        Ok(())
    }

    /// Decode \b this table from a \<loadtable> element
    /// (C++ `LoadTable::decode`, `jumptable.cc:49`).
    pub fn decode(&mut self, decoder: &mut dyn Decoder) -> KunaResult<()> {
        let elem_id = decoder.open_element_id(&ELEM_LOADTABLE)?;
        self.size = decoder.read_signed_integer_id(&ATTRIB_SIZE)? as int4;
        self.num = decoder.read_signed_integer_id(&ATTRIB_NUM)? as int4;
        self.addr = Address::decode(decoder)?;
        decoder.close_element(elem_id)?;
        Ok(())
    }

    /// Sort the entries and collapse any contiguous sequences into a single
    /// `LoadTable` entry (C++ `LoadTable::collapseTable`, `jumptable.cc:61`).
    pub fn collapse_table(table: &mut Vec<LoadTable>) {
        if table.is_empty() {
            return;
        }

        // Test if the table is already sorted and contiguous entries
        let mut issorted = true;
        let mut num = table[0].num;
        let size = table[0].size;
        // nextaddr = table[0].addr + size
        let mut nextaddr = &table[0].addr + (size as i64);

        for entry in table.iter().skip(1) {
            if entry.addr == nextaddr && entry.size == size {
                num += entry.num;
                nextaddr = &entry.addr + (entry.size as i64);
            } else {
                issorted = false;
                break;
            }
        }
        if issorted {
            // Table is sorted and contiguous.
            table.truncate(1); // Truncate everything but the first entry
            table[0].num = num;
            return;
        }

        // sort(table.begin(),table.end()) -- LoadTable::operator< compares by addr
        table.sort_by(|a, b| a.addr.cmp(&b.addr));

        // The C++ uses a two-iterator compaction (lastiter / iter). We mirror it
        // with explicit indices over the now-sorted vector, writing into the same
        // vector in place exactly as upstream does.
        let mut count = 1usize;
        let mut last = 0usize;
        // nextaddr = table[0].addr + table[0].size * table[0].num
        let mut nextaddr =
            &table[0].addr + ((table[0].size as i64).wrapping_mul(table[0].num as i64));
        let mut i = 1usize;
        while i < table.len() {
            if table[i].addr == nextaddr && table[i].size == table[last].size {
                table[last].num += table[i].num;
                nextaddr =
                    &table[i].addr + ((table[i].size as i64).wrapping_mul(table[i].num as i64));
            } else if nextaddr < table[i].addr || table[i].size != table[last].size {
                // Starting a new table
                last += 1;
                table[last] = table[i].clone();
                nextaddr =
                    &table[i].addr + ((table[i].size as i64).wrapping_mul(table[i].num as i64));
                count += 1;
            }
            i += 1;
        }
        // table.resize(count, LoadTable(nextaddr,0)) -- the fill element is only
        // used if count grows, which it cannot here (count <= original len), so
        // truncation is the faithful net effect.
        table.truncate(count);
    }
}

// ---------------------------------------------------------------------------
// PathMeld (jumptable.hh:72, jumptable.cc:795-1047)
// ---------------------------------------------------------------------------

/// A PcodeOp in the path set associated with the last Varnode in the
/// intersection (C++ `PathMeld::RootedOp`, `jumptable.hh:77`).
///
/// Links a PcodeOp to the point where the flow path to it split from the common
/// path.  `op == None` models the C++ `(PcodeOp *)0` "op split but did not
/// rejoin" sentinel.
#[derive(Debug, Clone, Copy)]
struct RootedOp {
    /// An op in the container (C++ `RootedOp::op`; `None` == split-and-dropped).
    op: Option<OpId>,
    /// The index, within `commonVn`, of the Varnode at the split point
    /// (C++ `RootedOp::rootVn`).
    root_vn: int4,
}

/// All paths from a (putative) switch variable to the `CPUI_BRANCHIND`
/// (C++ `PathMeld`, `jumptable.hh:72`).
///
/// Container for intersecting paths during the construction of a `JumpModel`.
/// Holds every PcodeOp from some starting Varnode through all paths to a
/// specific BRANCHIND.  Paths can split and rejoin.  Also tracks Varnodes
/// present on \e all paths -- the potential switch variables.
#[derive(Debug, Clone, Default)]
pub struct PathMeld {
    /// Varnodes in common with all paths (C++ `PathMeld::commonVn`).
    common_vn: Vec<VarnodeId>,
    /// All the ops for the melded paths (C++ `PathMeld::opMeld`).
    op_meld: Vec<RootedOp>,
}

impl PathMeld {
    /// Construct an empty container.
    pub fn new() -> PathMeld {
        PathMeld { common_vn: Vec::new(), op_meld: Vec::new() }
    }

    /// Calculate intersection of a new (marked) Varnode path with the old path
    /// (C++ `PathMeld::internalIntersect`, `jumptable.cc:795`).
    ///
    /// The new path of Varnodes must all be \e marked.  `commonVn` is replaced
    /// with the intersection, and `parentMap` is filled mapping each old index
    /// to its new index (-1 if cut out).
    fn internal_intersect(&mut self, fd: &mut Funcdata, parent_map: &mut Vec<int4>) {
        let mut new_vn: Vec<VarnodeId> = Vec::new();
        let mut last_intersect: int4;
        for &vn in self.common_vn.iter() {
            // Look for previously marked varnode, so we know it is in both lists
            if fd.vbank().get(vn).map(|v| v.is_mark()).unwrap_or(false) {
                last_intersect = new_vn.len() as int4;
                parent_map.push(last_intersect);
                new_vn.push(vn);
                fd.vbank_mut().get_mut(vn).unwrap().clear_mark();
            } else {
                parent_map.push(-1);
            }
        }
        self.common_vn = new_vn;
        last_intersect = -1;
        for i in (0..parent_map.len()).rev() {
            let val = parent_map[i];
            if val == -1 {
                // Fill in varnodes that are cut out of intersection with next
                // earliest varnode that is in intersection
                parent_map[i] = last_intersect;
            } else {
                last_intersect = val;
            }
        }
    }

    /// Meld in PcodeOps from a new path into \b this container
    /// (C++ `PathMeld::meldOps`, `jumptable.cc:833`).
    ///
    /// Execution order of the PcodeOps is maintained.  Returns the index of the
    /// last (earliest) Varnode in the common path or -1.
    fn meld_ops(
        &mut self,
        fd: &Funcdata,
        path: &[PcodeOpNode],
        cut_off: int4,
        parent_map: &[int4],
    ) -> int4 {
        // First update opMeld.rootVn with new intersection information
        for rooted in self.op_meld.iter_mut() {
            let pos = parent_map[rooted.root_vn as usize];
            if pos == -1 {
                rooted.op = None; // Op split but did not rejoin
            } else {
                rooted.root_vn = pos; // New index
            }
        }

        // Do a merge sort, keeping ops in execution order
        let mut new_meld: Vec<RootedOp> = Vec::new();
        let mut cur_root: int4 = -1;
        let mut meld_pos: usize = 0; // Ops moved from old opMeld into newMeld
        let mut last_block: Option<BlockId> = None;
        for node in path.iter().take(cut_off as usize) {
            let op = node.op; // Current op in the new path
            let mut cur_op: Option<OpId> = None;
            while meld_pos < self.op_meld.len() {
                let trial_op = match self.op_meld[meld_pos].op {
                    None => {
                        meld_pos += 1;
                        continue;
                    }
                    Some(t) => t,
                };
                let trial_parent = fd.obank().get(trial_op).unwrap().get_parent();
                let op_parent = fd.obank().get(op).unwrap().get_parent();
                if trial_parent != op_parent {
                    if op_parent == last_block {
                        cur_op = None; // op comes AFTER trialOp
                        break;
                    } else if trial_parent != last_block {
                        // Both trialOp and op come from different blocks that are
                        // not the lastBlock
                        let res = self.op_meld[meld_pos].root_vn; // Force truncatePath at (and above) this op

                        // Found a new cut point
                        self.op_meld = new_meld; // Take what we've melded so far
                        return res; // return the new cutpoint
                    }
                } else {
                    let trial_order =
                        fd.obank().get(trial_op).unwrap().get_seq_num().get_order();
                    let op_order = fd.obank().get(op).unwrap().get_seq_num().get_order();
                    if trial_order <= op_order {
                        cur_op = Some(trial_op); // op is equal to or comes later than trialOp
                        break;
                    }
                }
                last_block = trial_parent;
                new_meld.push(self.op_meld[meld_pos]); // Current old op moved into newMeld
                cur_root = self.op_meld[meld_pos].root_vn;
                meld_pos += 1;
            }
            if cur_op == Some(op) {
                new_meld.push(self.op_meld[meld_pos]);
                cur_root = self.op_meld[meld_pos].root_vn;
                meld_pos += 1;
            } else {
                new_meld.push(RootedOp { op: Some(op), root_vn: cur_root });
            }
            last_block = fd.obank().get(op).unwrap().get_parent();
        }
        self.op_meld = new_meld;
        -1
    }

    /// Truncate all paths at the given new Varnode index
    /// (C++ `PathMeld::truncatePaths`, `jumptable.cc:902`).
    fn truncate_paths(&mut self, cut_point: int4) {
        while self.op_meld.len() > 1 {
            if self.op_meld.last().unwrap().root_vn < cut_point {
                // If we see op using varnode earlier than cut point, keep that
                // and all subsequent ops
                break;
            }
            self.op_meld.pop(); // Otherwise cut the op
        }
        self.common_vn.truncate(cut_point as usize);
    }

    /// Copy paths from another container (C++ `PathMeld::set(const PathMeld&)`).
    pub fn set_from(&mut self, op2: &PathMeld) {
        self.common_vn = op2.common_vn.clone();
        self.op_meld = op2.op_meld.clone();
    }

    /// Initialize \b this to be a single path
    /// (C++ `PathMeld::set(const vector<PcodeOpNode>&)`, `jumptable.cc:923`).
    pub fn set_path(&mut self, fd: &Funcdata, path: &[PcodeOpNode]) {
        for (i, node) in path.iter().enumerate() {
            let vn = fd.obank().get(node.op).unwrap().get_in(node.slot).unwrap();
            self.op_meld.push(RootedOp { op: Some(node.op), root_vn: i as int4 });
            self.common_vn.push(vn);
        }
    }

    /// Initialize \b this container to a single node "path"
    /// (C++ `PathMeld::set(PcodeOp*,Varnode*)`, `jumptable.cc:936`).
    pub fn set_single(&mut self, op: OpId, vn: VarnodeId) {
        self.common_vn.push(vn);
        self.op_meld.push(RootedOp { op: Some(op), root_vn: 0 });
    }

    /// Append a new set of paths to \b this set of paths
    /// (C++ `PathMeld::append`, `jumptable.cc:948`).
    pub fn append(&mut self, op2: &PathMeld) {
        // commonVn.insert(begin, op2.commonVn...)
        let prefix_vn = op2.common_vn.clone();
        let n_vn = prefix_vn.len();
        let mut new_common = prefix_vn;
        new_common.extend(self.common_vn.iter().copied());
        self.common_vn = new_common;

        let prefix_ops = op2.op_meld.clone();
        let n_ops = prefix_ops.len();
        let mut new_meld = prefix_ops;
        new_meld.extend(self.op_meld.iter().copied());
        self.op_meld = new_meld;

        // Renumber all the rootVn refs to varnodes we have moved
        for rooted in self.op_meld.iter_mut().skip(n_ops) {
            rooted.root_vn += n_vn as int4;
        }
    }

    /// Clear \b this to be an empty container (C++ `PathMeld::clear`).
    pub fn clear(&mut self) {
        self.common_vn.clear();
        self.op_meld.clear();
    }

    /// Meld a new path into \b this container (C++ `PathMeld::meld`,
    /// `jumptable.cc:969`).
    pub fn meld(&mut self, fd: &mut Funcdata, path: &mut Vec<PcodeOpNode>) {
        let mut parent_map: Vec<int4> = Vec::new();

        for node in path.iter() {
            // Mark varnodes in the new path, so its easy to see intersection
            let vn = fd.obank().get(node.op).unwrap().get_in(node.slot).unwrap();
            fd.vbank_mut().get_mut(vn).unwrap().set_mark();
        }
        self.internal_intersect(fd, &mut parent_map); // Calculate varnode intersection, and map
        let mut cut_off: int4 = -1;

        // Calculate where the cutoff point is in the new path
        for (i, node) in path.iter().enumerate() {
            let vn = fd.obank().get(node.op).unwrap().get_in(node.slot).unwrap();
            if !fd.vbank().get(vn).unwrap().is_mark() {
                // If mark already cleared, we know it is in intersection
                cut_off = i as int4 + 1; // Cut-off must at least be past this -vn-
            } else {
                fd.vbank_mut().get_mut(vn).unwrap().clear_mark();
            }
        }
        let new_cutoff = self.meld_ops(fd, path, cut_off, &parent_map); // meld in new ops
        if new_cutoff >= 0 {
            // If not all ops could be ordered
            self.truncate_paths(new_cutoff); // Cut off at the point where we couldn't order
        }
        path.truncate(cut_off as usize);
    }

    /// Mark (or unmark) PcodeOps along the paths from the given start
    /// (C++ `PathMeld::markPaths`, `jumptable.cc:1001`).
    pub fn mark_paths(&self, fd: &mut Funcdata, val: bool, start_varnode: int4) {
        let mut start_op: int4 = -1;
        for i in (0..self.op_meld.len()).rev() {
            if self.op_meld[i].root_vn == start_varnode {
                start_op = i as int4;
                break;
            }
        }
        if start_op < 0 {
            return;
        }
        if val {
            for i in 0..=(start_op as usize) {
                if let Some(op) = self.op_meld[i].op {
                    fd.obank_mut().get_mut(op).unwrap().set_mark();
                }
            }
        } else {
            for i in 0..=(start_op as usize) {
                if let Some(op) = self.op_meld[i].op {
                    fd.obank_mut().get_mut(op).unwrap().clear_mark();
                }
            }
        }
    }

    /// Return the number of Varnodes common to all paths
    /// (C++ `PathMeld::numCommonVarnode`).
    pub fn num_common_varnode(&self) -> int4 {
        self.common_vn.len() as int4
    }

    /// Return the number of PcodeOps across all paths (C++ `PathMeld::numOps`).
    pub fn num_ops(&self) -> int4 {
        self.op_meld.len() as int4
    }

    /// Get the i-th common Varnode (C++ `PathMeld::getVarnode`).
    pub fn get_varnode(&self, i: int4) -> VarnodeId {
        self.common_vn[i as usize]
    }

    /// Get the split-point for the i-th PcodeOp (C++ `PathMeld::getOpParent`).
    pub fn get_op_parent(&self, i: int4) -> VarnodeId {
        self.common_vn[self.op_meld[i as usize].root_vn as usize]
    }

    /// Get the i-th PcodeOp (C++ `PathMeld::getOp`).  `None` models the dropped
    /// split-op sentinel.
    pub fn get_op(&self, i: int4) -> Option<OpId> {
        self.op_meld[i as usize].op
    }

    /// Find \e earliest PcodeOp that has a specific common Varnode as input
    /// (C++ `PathMeld::getEarliestOp`, `jumptable.cc:1024`).
    pub fn get_earliest_op(&self, pos: int4) -> Option<OpId> {
        for i in (0..self.op_meld.len()).rev() {
            if self.op_meld[i].root_vn == pos {
                return self.op_meld[i].op;
            }
        }
        None
    }

    /// Return \b true if a LOAD exists in the common path
    /// (C++ `PathMeld::isLoadInPath`, `jumptable.cc:1037`).
    pub fn is_load_in_path(&self, fd: &Funcdata, mut i: int4) -> bool {
        while i > 0 {
            i -= 1;
            let vn = self.common_vn[i as usize];
            let v = fd.vbank().get(vn).unwrap();
            if !v.is_written() {
                continue;
            }
            let def = v.get_def().unwrap();
            if fd.obank().get(def).unwrap().code() == OpCode::CPUI_LOAD {
                return true;
            }
        }
        false
    }

    /// Return \b true if \b this container holds no paths (C++ `PathMeld::empty`).
    pub fn empty(&self) -> bool {
        self.common_vn.is_empty()
    }
}

// ---------------------------------------------------------------------------
// GuardRecord (jumptable.hh:138, jumptable.cc:599-786)
// ---------------------------------------------------------------------------

/// A (putative) switch variable Varnode and a constraint imposed by a CBRANCH
/// (C++ `GuardRecord`, `jumptable.hh:138`).
///
/// Constrains a specific Varnode.  If the associated CBRANCH is followed along
/// the path that reaches the switch's BRANCHIND, then we have an explicit
/// description of the possible values the Varnode can hold.
#[derive(Debug, Clone)]
pub struct GuardRecord {
    /// PcodeOp CBRANCH that branches around the switch (`None` == cleared/unused).
    cbranch: Option<OpId>,
    /// The immediate PcodeOp causing the restriction (C++ `GuardRecord::readOp`).
    read_op: Option<OpId>,
    /// The Varnode being restricted (C++ `GuardRecord::vn`).
    vn: VarnodeId,
    /// Value being (quasi)copied to the Varnode (C++ `GuardRecord::baseVn`).
    base_vn: VarnodeId,
    /// Specific CBRANCH path going to the switch (C++ `GuardRecord::indpath`).
    indpath: int4,
    /// Number of bits copied (all other bits are zero)
    /// (C++ `GuardRecord::bitsPreserved`).
    bits_preserved: int4,
    /// Range of values causing the CBRANCH to take the path to the switch.
    range: CircleRange,
    /// \b true if guarding CBRANCH is duplicated across multiple blocks.
    unrolled: bool,
}

impl GuardRecord {
    /// Construct a guard record (C++ `GuardRecord::GuardRecord`, `jumptable.cc:614`).
    pub fn new(
        fd: &Funcdata,
        b_op: OpId,
        r_op: OpId,
        path: int4,
        rng: CircleRange,
        v: VarnodeId,
        unr: bool,
    ) -> GuardRecord {
        let mut bits_preserved = 0;
        let base_vn = Self::quasi_copy(fd, v, &mut bits_preserved); // Look for varnode whose bits are copied
        GuardRecord {
            cbranch: Some(b_op),
            read_op: Some(r_op),
            vn: v,
            base_vn,
            indpath: path,
            bits_preserved,
            range: rng,
            unrolled: unr,
        }
    }

    /// Is \b this guard duplicated across multiple blocks (C++ `isUnrolled`).
    pub fn is_unrolled(&self) -> bool {
        self.unrolled
    }

    /// Get the CBRANCH associated with \b this guard (C++ `getBranch`).
    pub fn get_branch(&self) -> Option<OpId> {
        self.cbranch
    }

    /// Get the PcodeOp immediately causing the restriction (C++ `getReadOp`).
    pub fn get_read_op(&self) -> Option<OpId> {
        self.read_op
    }

    /// Get the specific path index going towards the switch (C++ `getPath`).
    pub fn get_path(&self) -> int4 {
        self.indpath
    }

    /// Get the range of values causing the switch path to be taken (C++ `getRange`).
    pub fn get_range(&self) -> &CircleRange {
        &self.range
    }

    /// (kuna) Get the Varnode this guard restricts (C++ `GuardRecord::vn`).
    pub fn get_vn(&self) -> VarnodeId {
        self.vn
    }

    /// Mark \b this guard as unused (C++ `GuardRecord::clear`).
    pub fn clear(&mut self) {
        self.cbranch = None;
    }

    /// Determine if \b this guard applies to the given Varnode
    /// (C++ `GuardRecord::valueMatch`, `jumptable.cc:638`).
    ///
    /// Returns 0 (clearly different), 1 (clearly the same value), or 2 (same
    /// value pending no writes between their defining ops).  (kuna) Two LOADs
    /// through addresses computed the same way from the same Varnodes, such
    /// as a guard's `cmp byte [rax+rcx]` and the index's `movzx [rax+rcx]`,
    /// also return 2 when no STORE or call lies between them.
    pub fn value_match(
        &self,
        fd: &Funcdata,
        vn2: VarnodeId,
        base_vn2: VarnodeId,
        bits_preserved2: int4,
    ) -> int4 {
        if self.vn == vn2 {
            return 1; // Same varnode, same value
        }
        let load_op: Option<OpId>;
        let load_op2: Option<OpId>;
        if self.bits_preserved == bits_preserved2 {
            // Are the same number of bits being copied
            if self.base_vn == base_vn2 {
                // Are bits being copied from same varnode
                return 1; // If so, values are the same
            }
            load_op = fd.vbank().get(self.base_vn).unwrap().get_def();
            load_op2 = fd.vbank().get(base_vn2).unwrap().get_def();
        } else {
            load_op = fd.vbank().get(self.vn).unwrap().get_def();
            load_op2 = fd.vbank().get(vn2).unwrap().get_def();
        }
        let load_op = match load_op {
            None => return 0,
            Some(o) => o,
        };
        let load_op2 = match load_op2 {
            None => return 0,
            Some(o) => o,
        };
        if Self::one_off_match(fd, load_op, load_op2) == 1 {
            // Check for simple duplicate calculations
            return 1;
        }
        if fd.obank().get(load_op).unwrap().code() != OpCode::CPUI_LOAD {
            return 0;
        }
        if fd.obank().get(load_op2).unwrap().code() != OpCode::CPUI_LOAD {
            return 0;
        }
        let l0 = fd.obank().get(load_op).unwrap().get_in(0).unwrap();
        let l20 = fd.obank().get(load_op2).unwrap().get_in(0).unwrap();
        if fd.vbank().get(l0).unwrap().get_offset()
            != fd.vbank().get(l20).unwrap().get_offset()
        {
            return 0;
        }
        let ptr = fd.obank().get(load_op).unwrap().get_in(1).unwrap();
        let ptr2 = fd.obank().get(load_op2).unwrap().get_in(1).unwrap();
        if Self::offset_pointers_match(fd, ptr, ptr2)
            || (same_value_through(fd, ptr, ptr2, SAME_VALUE_DEPTH, false)
                && Self::no_write_between(fd, load_op, load_op2))
        {
            return 2;
        }
        0
    }

    /// The pointer forms upstream accepts for two LOADs of one value: the same
    /// Varnode, or the same base plus equal constants.
    fn offset_pointers_match(fd: &Funcdata, ptr: VarnodeId, ptr2: VarnodeId) -> bool {
        if ptr == ptr2 {
            return true;
        }
        let def = |vn: VarnodeId| {
            fd.vbank()
                .get(vn)
                .and_then(|v| v.get_def())
                .and_then(|op| fd.obank().get(op))
                .filter(|op| op.code() == OpCode::CPUI_INT_ADD)
        };
        let (Some(addop), Some(addop2)) = (def(ptr), def(ptr2)) else {
            return false;
        };
        let (Some(constvn), Some(constvn2)) = (addop.get_in(1), addop2.get_in(1)) else {
            return false;
        };
        addop.get_in(0) == addop2.get_in(0) && matching_constants(fd, constvn, constvn2)
    }

    /// (kuna) Whether one of LOADs `a` and `b` reaches the other with no
    /// intervening STORE or call, through blocks with a single predecessor:
    /// two reads of equal addresses then hold one value.
    fn no_write_between(fd: &Funcdata, a: OpId, b: OpId) -> bool {
        Self::reaches_without_write(fd, a, b) || Self::reaches_without_write(fd, b, a)
    }

    fn reaches_without_write(fd: &Funcdata, first: OpId, last: OpId) -> bool {
        let Some(mut bl) = fd.obank().get(last).and_then(|op| op.get_parent()) else {
            return false;
        };
        let mut stop = Some(last);
        for _ in 0..NO_WRITE_BLOCKS {
            let ops = fd.bb_ops(bl);
            let end = stop
                .and_then(|s| ops.iter().position(|&op| op == s))
                .unwrap_or(ops.len());
            for &op in ops[..end].iter().rev() {
                if op == first {
                    return true;
                }
                let writes = fd.obank().get(op).is_none_or(|o| {
                    matches!(
                        o.code(),
                        OpCode::CPUI_STORE
                            | OpCode::CPUI_CALL
                            | OpCode::CPUI_CALLIND
                            | OpCode::CPUI_CALLOTHER
                    )
                });
                if writes {
                    return false;
                }
            }
            if fd.bblocks_ref().block(bl).size_in() != 1 {
                return false;
            }
            bl = fd.bblocks_ref().block(bl).get_in(0);
            stop = None;
        }
        false
    }

    /// Return 1 if the two given PcodeOps produce exactly the same value, 0
    /// otherwise (C++ `GuardRecord::oneOffMatch`, `jumptable.cc:685`).
    pub fn one_off_match(fd: &Funcdata, op1: OpId, op2: OpId) -> int4 {
        let c1 = fd.obank().get(op1).unwrap().code();
        if c1 != fd.obank().get(op2).unwrap().code() {
            return i32::from(
                fd.get_arch().highslice_guard
                    && crate::p2_lift::kuna_highslice_guard::matches(fd, op1, op2),
            );
        }
        match c1 {
            OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_SUBPIECE => {
                if fd.obank().get(op2).unwrap().get_in(0) != fd.obank().get(op1).unwrap().get_in(0)
                {
                    return 0;
                }
                let a = fd.obank().get(op2).unwrap().get_in(1).unwrap();
                let b = fd.obank().get(op1).unwrap().get_in(1).unwrap();
                if matching_constants(fd, a, b) {
                    return 1;
                }
            }
            _ => {}
        }
        0
    }

    /// Compute the source of a quasi-COPY chain for the given Varnode
    /// (C++ `GuardRecord::quasiCopy`, `jumptable.cc:720`).
    ///
    /// A value is a \b quasi-copy if a sequence of PcodeOps producing it always
    /// hold the value as the least significant bits of their output, possibly
    /// with other non-zero values in the upper bits.  Computes the earliest
    /// ancestor Varnode for which `vn` is a quasi-copy, and the number of
    /// preserved low bits.
    pub fn quasi_copy(fd: &Funcdata, mut vn: VarnodeId, bits_preserved: &mut int4) -> VarnodeId {
        *bits_preserved = mostsigbit_set(fd.vbank().get(vn).unwrap().get_nz_mask()) + 1;
        if *bits_preserved == 0 {
            return vn;
        }
        // mask = ((1<<1) << (bitsPreserved-1)) - 1
        let mut mask: uintb = 1u64 << 1;
        mask <<= *bits_preserved - 1;
        mask = mask.wsub(1);
        let mut op = fd.vbank().get(vn).unwrap().get_def();
        while let Some(o) = op {
            let oc = fd.obank().get(o).unwrap().code();
            match oc {
                OpCode::CPUI_COPY => {
                    vn = fd.obank().get(o).unwrap().get_in(0).unwrap();
                    op = fd.vbank().get(vn).unwrap().get_def();
                }
                OpCode::CPUI_INT_AND => {
                    let const_vn = fd.obank().get(o).unwrap().get_in(1).unwrap();
                    let cv = fd.vbank().get(const_vn).unwrap();
                    if cv.is_constant() && cv.get_offset() == mask {
                        vn = fd.obank().get(o).unwrap().get_in(0).unwrap();
                        op = fd.vbank().get(vn).unwrap().get_def();
                    } else {
                        op = None;
                    }
                }
                OpCode::CPUI_INT_OR => {
                    let const_vn = fd.obank().get(o).unwrap().get_in(1).unwrap();
                    let cv = fd.vbank().get(const_vn).unwrap();
                    if cv.is_constant() && ((cv.get_offset() | mask) == (cv.get_offset() ^ mask)) {
                        vn = fd.obank().get(o).unwrap().get_in(0).unwrap();
                        op = fd.vbank().get(vn).unwrap().get_def();
                    } else {
                        op = None;
                    }
                }
                OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => {
                    let in0 = fd.obank().get(o).unwrap().get_in(0).unwrap();
                    if fd.vbank().get(in0).unwrap().get_size() * 8 >= *bits_preserved {
                        vn = in0;
                        op = fd.vbank().get(vn).unwrap().get_def();
                    } else {
                        op = None;
                    }
                }
                OpCode::CPUI_PIECE => {
                    let in1 = fd.obank().get(o).unwrap().get_in(1).unwrap();
                    if fd.vbank().get(in1).unwrap().get_size() * 8 >= *bits_preserved {
                        vn = in1;
                        op = fd.vbank().get(vn).unwrap().get_def();
                    } else {
                        op = None;
                    }
                }
                OpCode::CPUI_SUBPIECE => {
                    let const_vn = fd.obank().get(o).unwrap().get_in(1).unwrap();
                    let cv = fd.vbank().get(const_vn).unwrap();
                    if cv.is_constant() && cv.get_offset() == 0 {
                        vn = fd.obank().get(o).unwrap().get_in(0).unwrap();
                        op = fd.vbank().get(vn).unwrap().get_def();
                    } else {
                        op = None;
                    }
                }
                _ => {
                    op = None;
                }
            }
        }
        vn
    }
}

/// Check if the two given Varnodes are matching constants
/// (C++ `matching_constants`, `jumptable.cc:599`).
fn matching_constants(fd: &Funcdata, vn1: VarnodeId, vn2: VarnodeId) -> bool {
    let v1 = fd.vbank().get(vn1).unwrap();
    if !v1.is_constant() {
        return false;
    }
    let v2 = fd.vbank().get(vn2).unwrap();
    if !v2.is_constant() {
        return false;
    }
    if v1.get_offset() != v2.get_offset() {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// JumpValues iterator family (jumptable.hh:166-231, jumptable.cc:261-388)
// ---------------------------------------------------------------------------

/// (kuna) Fails a walk over a switch variable's values once the per-function
/// budget is spent, so a model with a long range ends with its drive: every
/// recovery loop advances through [`JumpValues::next`].
fn walk_within_budget() -> KunaResult<()> {
    if !crate::decompile_drive::budget_probe() {
        return Ok(());
    }
    crate::decompile_drive::note_budget_site(|| "jump-table value walk".to_string());
    Err(KunaError::lowlevel("Jumptable value walk ran past the per-function budget"))
}

/// An iterator over values a switch variable can take (C++ `JumpValues`,
/// `jumptable.hh:166`).
///
/// Provides start values for emulation of a jump-table model.  Each value can
/// be associated with a starting Varnode and PcodeOp via [`JumpValues::get_start_varnode`]
/// and [`JumpValues::get_start_op`].
pub trait JumpValues {
    /// Truncate the number of values to the given number (C++ `truncate`).
    fn truncate(&mut self, nm: int4);
    /// Return the number of values the variables can take (C++ `getSize`).
    fn get_size(&self) -> uintb;
    /// Return \b true if the given value is in the set of possible values.
    fn contains(&self, val: uintb) -> KunaResult<bool>;
    /// Initialize \b this for iterating over the set of possible values; returns
    /// \b true if there are any values to iterate over.
    fn initialize_for_reading(&mut self) -> bool;
    /// Advance the iterator, return \b true if there is another value.
    fn next(&mut self) -> KunaResult<bool>;
    /// Get the current value (C++ `getValue`).
    fn get_value(&self) -> uintb;
    /// Get the Varnode associated with the current value (C++ `getStartVarnode`).
    fn get_start_varnode(&self) -> Option<VarnodeId>;
    /// Get the PcodeOp associated with the current value (C++ `getStartOp`).
    fn get_start_op(&self) -> Option<OpId>;
    /// Return \b true if the current value can be reversed to get a label.
    fn is_reversible(&self) -> bool;
    /// Clone \b this iterator (C++ `clone`).
    fn clone_box(&self) -> Box<dyn JumpValues>;
    /// Mutable access to the range/start setters common to both iterator
    /// variants (the `setRange`/`setStartVn`/`setStartOp`/`truncate` surface the
    /// model writes during recovery).
    fn as_setters_mut(&mut self) -> &mut dyn JumpValuesSetters;
}

/// The mutable setter surface common to [`JumpValuesRange`] and
/// [`JumpValuesRangeDefault`] (both write the same base range/start fields during
/// model recovery: C++ `jrange->setRange(...)`, `setStartVn`, `setStartOp`).
pub trait JumpValuesSetters {
    /// Set the value range (C++ `setRange`).
    fn set_range(&mut self, rng: CircleRange);
    /// Set the normalized switch Varnode (C++ `setStartVn`).
    fn set_start_vn(&mut self, vn: VarnodeId);
    /// Set the starting PcodeOp (C++ `setStartOp`).
    fn set_start_op(&mut self, op: OpId);
    /// Truncate the iterated value count (C++ `truncate`).
    fn truncate(&mut self, nm: int4);
}

impl JumpValuesSetters for JumpValuesRange {
    fn set_range(&mut self, rng: CircleRange) {
        JumpValuesRange::set_range(self, rng)
    }
    fn set_start_vn(&mut self, vn: VarnodeId) {
        JumpValuesRange::set_start_vn(self, vn)
    }
    fn set_start_op(&mut self, op: OpId) {
        JumpValuesRange::set_start_op(self, op)
    }
    fn truncate(&mut self, nm: int4) {
        <Self as JumpValues>::truncate(self, nm)
    }
}

impl JumpValuesSetters for JumpValuesRangeDefault {
    fn set_range(&mut self, rng: CircleRange) {
        JumpValuesRangeDefault::set_range(self, rng)
    }
    fn set_start_vn(&mut self, vn: VarnodeId) {
        JumpValuesRangeDefault::set_start_vn(self, vn)
    }
    fn set_start_op(&mut self, op: OpId) {
        JumpValuesRangeDefault::set_start_op(self, op)
    }
    fn truncate(&mut self, nm: int4) {
        <Self as JumpValues>::truncate(self, nm)
    }
}

/// Single entry switch variable that can take a range of values
/// (C++ `JumpValuesRange`, `jumptable.hh:188`).
#[derive(Debug, Clone, Default)]
pub struct JumpValuesRange {
    /// Acceptable range of values for the normalized switch variable.
    range: CircleRange,
    /// Exact values reached through an immutable map when its byte-sized
    /// output range is wider than the values the map can actually produce.
    explicit_values: Option<Vec<uintb>>,
    /// Current index while iterating `explicit_values`.
    explicit_index: usize,
    /// Varnode representing the normalized switch variable
    /// (C++ `JumpValuesRange::normqvn`).
    normqvn: Option<VarnodeId>,
    /// First PcodeOp in the jump-table calculation (C++ `JumpValuesRange::startop`).
    startop: Option<OpId>,
    /// The current value pointed to by the iterator (C++ `JumpValuesRange::curval`).
    curval: uintb,
}

impl JumpValuesRange {
    /// Construct an empty range iterator.
    pub fn new() -> JumpValuesRange {
        JumpValuesRange::default()
    }

    /// Set the range of values explicitly (C++ `setRange`).
    pub fn set_range(&mut self, rng: CircleRange) {
        self.range = rng;
        self.explicit_values = None;
        self.explicit_index = 0;
    }

    /// Set a finite, possibly non-contiguous value domain proved by emulating
    /// a bounded index through read-only loads.
    fn set_values(&mut self, mut values: Vec<uintb>) {
        values.sort_unstable();
        values.dedup();
        self.explicit_values = Some(values);
        self.explicit_index = 0;
    }

    /// Set the normalized switch Varnode explicitly (C++ `setStartVn`).
    pub fn set_start_vn(&mut self, vn: VarnodeId) {
        self.normqvn = Some(vn);
    }

    /// Set the starting PcodeOp explicitly (C++ `setStartOp`).
    pub fn set_start_op(&mut self, op: OpId) {
        self.startop = Some(op);
    }
}

impl JumpValues for JumpValuesRange {
    fn truncate(&mut self, nm: int4) {
        if let Some(values) = &mut self.explicit_values {
            values.truncate(nm.max(0) as usize);
            self.explicit_index = self.explicit_index.min(values.len().saturating_sub(1));
            return;
        }
        // jumptable.cc:261
        let mut range_size: int4 = 8 * 8 - count_leading_zeros(self.range.get_mask());
        range_size >>= 3;
        let left = self.range.get_min();
        let step = self.range.get_step();
        // right = (left + step*nm) & mask
        let right = left.wadd((step as uintb).wmul(nm as uintb)) & self.range.get_mask();
        self.range.set_range(left, right, range_size, step);
    }

    fn get_size(&self) -> uintb {
        if let Some(values) = &self.explicit_values {
            return values.len() as uintb;
        }
        self.range.get_size()
    }

    fn contains(&self, val: uintb) -> KunaResult<bool> {
        if let Some(values) = &self.explicit_values {
            return Ok(values.binary_search(&val).is_ok());
        }
        Ok(self.range.contains_val(val))
    }

    fn initialize_for_reading(&mut self) -> bool {
        if let Some(values) = &self.explicit_values {
            self.explicit_index = 0;
            return !values.is_empty();
        }
        if self.range.get_size() == 0 {
            return false;
        }
        self.curval = self.range.get_min();
        true
    }

    fn next(&mut self) -> KunaResult<bool> {
        walk_within_budget()?;
        if let Some(values) = &self.explicit_values {
            if self.explicit_index + 1 >= values.len() {
                return Ok(false);
            }
            self.explicit_index += 1;
            return Ok(true);
        }
        let mut cv = self.curval;
        let r = self.range.get_next(&mut cv);
        self.curval = cv;
        Ok(r)
    }

    fn get_value(&self) -> uintb {
        if let Some(values) = &self.explicit_values {
            return values[self.explicit_index];
        }
        self.curval
    }

    fn get_start_varnode(&self) -> Option<VarnodeId> {
        self.normqvn
    }

    fn get_start_op(&self) -> Option<OpId> {
        self.startop
    }

    fn is_reversible(&self) -> bool {
        true
    }

    fn clone_box(&self) -> Box<dyn JumpValues> {
        Box::new(JumpValuesRange {
            range: self.range.clone(),
            explicit_values: self.explicit_values.clone(),
            explicit_index: 0,
            normqvn: self.normqvn,
            startop: self.startop,
            curval: 0,
        })
    }

    fn as_setters_mut(&mut self) -> &mut dyn JumpValuesSetters {
        self
    }
}

/// A jump-table starting range with two possible execution paths
/// (C++ `JumpValuesRangeDefault`, `jumptable.hh:214`).
///
/// Extends [`JumpValuesRange`] with a second entry point that takes only a
/// single value, which comes last in the iteration.
#[derive(Debug, Clone, Default)]
pub struct JumpValuesRangeDefault {
    /// The base single-entry range iterator.
    base: JumpValuesRange,
    /// The extra value (C++ `JumpValuesRangeDefault::extravalue`).
    extravalue: uintb,
    /// The starting Varnode associated with the extra value
    /// (C++ `JumpValuesRangeDefault::extravn`).
    extravn: Option<VarnodeId>,
    /// The starting PcodeOp associated with the extra value
    /// (C++ `JumpValuesRangeDefault::extraop`).
    extraop: Option<OpId>,
    /// \b true if the extra value has been visited by the iterator.
    lastvalue: bool,
}

impl JumpValuesRangeDefault {
    /// Construct an empty default-range iterator.
    pub fn new() -> JumpValuesRangeDefault {
        JumpValuesRangeDefault::default()
    }

    /// Set the range of values explicitly (delegates to base; C++ `setRange`).
    pub fn set_range(&mut self, rng: CircleRange) {
        self.base.set_range(rng);
    }

    /// Set the normalized switch Varnode (delegates to base; C++ `setStartVn`).
    pub fn set_start_vn(&mut self, vn: VarnodeId) {
        self.base.set_start_vn(vn);
    }

    /// Set the starting PcodeOp (delegates to base; C++ `setStartOp`).
    pub fn set_start_op(&mut self, op: OpId) {
        self.base.set_start_op(op);
    }

    /// Set the extra value explicitly (C++ `setExtraValue`).
    pub fn set_extra_value(&mut self, val: uintb) {
        self.extravalue = val;
    }

    /// Set the associated start Varnode (C++ `setDefaultVn`).
    pub fn set_default_vn(&mut self, vn: VarnodeId) {
        self.extravn = Some(vn);
    }

    /// Set the associated start PcodeOp (C++ `setDefaultOp`).
    pub fn set_default_op(&mut self, op: OpId) {
        self.extraop = Some(op);
    }
}

impl JumpValues for JumpValuesRangeDefault {
    fn truncate(&mut self, nm: int4) {
        <JumpValuesRange as JumpValues>::truncate(&mut self.base, nm);
    }

    fn get_size(&self) -> uintb {
        self.base.range.get_size() + 1
    }

    fn contains(&self, val: uintb) -> KunaResult<bool> {
        if self.extravalue == val {
            return Ok(true);
        }
        Ok(self.base.range.contains_val(val))
    }

    fn initialize_for_reading(&mut self) -> bool {
        if self.base.range.get_size() == 0 {
            self.base.curval = self.extravalue;
            self.lastvalue = true;
        } else {
            self.base.curval = self.base.range.get_min();
            self.lastvalue = false;
        }
        true
    }

    fn next(&mut self) -> KunaResult<bool> {
        if self.lastvalue {
            return Ok(false);
        }
        walk_within_budget()?;
        let mut cv = self.base.curval;
        if self.base.range.get_next(&mut cv) {
            self.base.curval = cv;
            return Ok(true);
        }
        self.lastvalue = true;
        self.base.curval = self.extravalue;
        Ok(true)
    }

    fn get_value(&self) -> uintb {
        self.base.curval
    }

    fn get_start_varnode(&self) -> Option<VarnodeId> {
        if self.lastvalue {
            self.extravn
        } else {
            self.base.normqvn
        }
    }

    fn get_start_op(&self) -> Option<OpId> {
        if self.lastvalue {
            self.extraop
        } else {
            self.base.startop
        }
    }

    fn is_reversible(&self) -> bool {
        !self.lastvalue // The -extravalue- is not reversible
    }

    fn clone_box(&self) -> Box<dyn JumpValues> {
        Box::new(JumpValuesRangeDefault {
            base: JumpValuesRange {
                range: self.base.range.clone(),
                explicit_values: None,
                explicit_index: 0,
                normqvn: self.base.normqvn,
                startop: self.base.startop,
                curval: 0,
            },
            extravalue: self.extravalue,
            extravn: self.extravn,
            extraop: self.extraop,
            lastvalue: false,
        })
    }

    fn as_setters_mut(&mut self) -> &mut dyn JumpValuesSetters {
        self
    }
}

// ---------------------------------------------------------------------------
// JumpModel trait + JumpModelTrivial (jumptable.hh:243-366)
// ---------------------------------------------------------------------------

/// A jump-table execution model (C++ `JumpModel`, `jumptable.hh:243`).
///
/// Holds model details and recovers them in stages.  The model concepts:
/// the Address Table, the Normalized/Unnormalized Switch Variables, the case
/// labels, and the guards.
///
/// STUB note: many model methods require absent subsystems (emulation, the
/// loader, TypeOp reverse-eval, structuring).  Those are `// STUB(...)` `Err`
/// shells.  The trait surface itself is the faithful C++ virtual interface.
pub trait JumpModel {
    /// Return \b true if \b this model was manually overridden (C++ `isOverride`).
    fn is_override(&self) -> bool;
    /// Return the number of entries in the address table (C++ `getTableSize`).
    fn get_table_size(&self) -> int4;
    /// Attempt to recover details of the model, given a specific BRANCHIND
    /// (C++ `recoverModel`).
    fn recover_model(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) -> KunaResult<bool>;
    /// Construct the explicit list of target addresses (C++ `buildAddresses`).
    fn build_addresses(
        &self,
        fd: &Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        loadpoints: Option<&mut Vec<LoadTable>>,
        loadcounts: Option<&mut Vec<int4>>,
    ) -> KunaResult<()>;
    /// Recover the unnormalized switch variable (C++ `findUnnormalized`).
    fn find_unnormalized(
        &mut self,
        fd: &mut Funcdata,
        maxaddsub: uint4,
        maxleftright: uint4,
        maxext: uint4,
    ) -> KunaResult<()>;
    /// Recover \e case labels associated with the Address table (C++ `buildLabels`).
    fn build_labels(
        &self,
        fd: &mut Funcdata,
        addresstable: &mut [Address],
        label: &mut Vec<uintb>,
        orig: &dyn JumpModel,
    ) -> KunaResult<()>;
    /// Do normalization of the given switch specific to \b this model
    /// (C++ `foldInNormalization`).  Returns the final unnormalized switch
    /// Varnode (or `None`).
    fn fold_in_normalization(&mut self, fd: &mut Funcdata, indop: OpId)
        -> KunaResult<Option<VarnodeId>>;
    /// Eliminate any \e guard code involved in computing the switch destination
    /// (C++ `foldInGuards`).
    fn fold_in_guards(&mut self, fd: &mut Funcdata, jump: &mut JumpTable) -> KunaResult<bool>;
    /// Perform a sanity check on recovered addresses (C++ `sanityCheck`).
    fn sanity_check(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        loadpoints: &mut Vec<LoadTable>,
        loadcounts: Option<&Vec<int4>>,
    ) -> KunaResult<bool>;
    /// Clone \b this model (C++ `clone`).
    fn clone_box(&self) -> Box<dyn JumpModel>;
    /// (kuna) Is the table's last address the synthetic return a dispatch
    /// takes when its target is the caller's return address?
    fn kuna_returns_to_caller(&self) -> bool {
        false
    }
    /// Downcast support: `buildLabels` receives the \e orig model as a
    /// `&dyn JumpModel` and (in C++) `static_cast`s it to `const JumpBasic *`.
    fn as_any(&self) -> &dyn std::any::Any;
    /// Clear any non-permanent aspects of the model (C++ `clear`).
    fn clear(&mut self) {}
    /// (kuna `switchrunonguard`) Whether the sanity check replaced the
    /// model's values, so the table must be built again from them; clears
    /// the request.
    fn take_rebuild(&mut self) -> bool {
        false
    }
    /// Encode \b this model to a stream (C++ `encode`).
    fn encode(&self, _encoder: &mut dyn Encoder) -> KunaResult<()> {
        Ok(())
    }
    /// Decode \b this model from a stream (C++ `decode`).
    fn decode(&mut self, _decoder: &mut dyn Decoder) -> KunaResult<()> {
        Ok(())
    }
}

/// A trivial jump-table model, where the BRANCHIND input Varnode is the switch
/// variable (C++ `JumpModelTrivial`, `jumptable.hh:350`).
///
/// Treats the input Varnode to the BRANCHIND as the switch variable, recovering
/// its possible values from the existing block structure.  Used when flow
/// following recovers destinations but switch normalization cannot recover the
/// model.
#[derive(Debug, Clone, Default)]
pub struct JumpModelTrivial {
    /// Number of addresses in the table as reported by the JumpTable.
    size: uint4,
}

impl JumpModelTrivial {
    /// Construct a trivial model (C++ `JumpModelTrivial(JumpTable*)`).
    pub fn new() -> JumpModelTrivial {
        JumpModelTrivial { size: 0 }
    }
}

impl JumpModel for JumpModelTrivial {
    fn is_override(&self) -> bool {
        false
    }

    fn get_table_size(&self) -> int4 {
        self.size as int4
    }

    fn recover_model(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        matchsize: uint4,
        _maxtablesize: uint4,
    ) -> KunaResult<bool> {
        // jumptable.cc:390
        let parent = fd
            .obank()
            .get(indop)
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("JumpModelTrivial: BRANCHIND has no parent block"))?;
        self.size = fd.bblocks_ref().block(parent).size_out() as uint4;
        Ok((self.size != 0) && (self.size <= matchsize))
    }

    fn build_addresses(
        &self,
        fd: &Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        _loadpoints: Option<&mut Vec<LoadTable>>,
        _loadcounts: Option<&mut Vec<int4>>,
    ) -> KunaResult<()> {
        // jumptable.cc:397
        addresstable.clear();
        let bl = fd
            .obank()
            .get(indop)
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("JumpModelTrivial: BRANCHIND has no parent block"))?;
        let nout = fd.bblocks_ref().block(bl).size_out();
        for i in 0..nout {
            let outbl = fd.bblocks_ref().block(bl).get_out(i);
            addresstable.push(block_get_start(&fd.bblocks_ref().arena, outbl));
        }
        Ok(())
    }

    fn find_unnormalized(
        &mut self,
        _fd: &mut Funcdata,
        _maxaddsub: uint4,
        _maxleftright: uint4,
        _maxext: uint4,
    ) -> KunaResult<()> {
        Ok(())
    }

    fn build_labels(
        &self,
        _fd: &mut Funcdata,
        addresstable: &mut [Address],
        label: &mut Vec<uintb>,
        _orig: &dyn JumpModel,
    ) -> KunaResult<()> {
        // jumptable.cc:408 -- Address itself is the label
        for a in addresstable.iter() {
            label.push(a.get_offset());
        }
        Ok(())
    }

    fn fold_in_normalization(
        &mut self,
        _fd: &mut Funcdata,
        _indop: OpId,
    ) -> KunaResult<Option<VarnodeId>> {
        Ok(None)
    }

    fn fold_in_guards(&mut self, _fd: &mut Funcdata, _jump: &mut JumpTable) -> KunaResult<bool> {
        Ok(false)
    }

    fn sanity_check(
        &mut self,
        _fd: &mut Funcdata,
        _indop: OpId,
        _addresstable: &mut Vec<Address>,
        _loadpoints: &mut Vec<LoadTable>,
        _loadcounts: Option<&Vec<int4>>,
    ) -> KunaResult<bool> {
        Ok(true)
    }

    fn clone_box(&self) -> Box<dyn JumpModel> {
        Box::new(JumpModelTrivial { size: self.size })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------------------------------
// JumpBasic static helpers (jumptable.hh:374, jumptable.cc:425-547)
// ---------------------------------------------------------------------------

/// (kuna) Concrete-evaluate a guard boolean expression as a function of the
/// chosen switch-index value `v` (helper for `JumpBasic::scan_guard_tree`).
///
/// `offmap` maps the meld index varnode (and its constant-offset register-reused
/// relatives) to `v + off`; every other leaf must be a constant or be reachable
/// through evaluable arithmetic / comparison / boolean ops.  Returns the value of
/// `vn` (masked to its width), or `None` when the expression cannot be evaluated
/// (an unmodelled op or an unresolved input) — in which case the caller declines
/// the bound.  `budget` bounds the recursion (a DAG-evaluation backstop).
fn eval_guard_expr(
    fd: &Funcdata,
    vn: VarnodeId,
    offmap: &BTreeMap<VarnodeId, uintb>,
    v: uintb,
    budget: &mut i64,
) -> Option<uintb> {
    if *budget <= 0 {
        return None;
    }
    *budget -= 1;
    let vr = fd.vbank().get(vn)?;
    let size = vr.get_size();
    let mask = calc_mask(size);
    if let Some(&off) = offmap.get(&vn) {
        return Some(v.wrapping_add(off) & mask);
    }
    if vr.is_constant() {
        return Some(vr.get_offset() & mask);
    }
    let def = vr.get_def()?;
    let op = fd.obank().get(def)?;
    let code = op.code();
    // Sign-extend a value of `insize` bytes to a full `i64`.
    let sext = |val: uintb, insize: int4| -> i64 {
        let bits = (insize as u32) * 8;
        if bits == 0 || bits >= 64 {
            val as i64
        } else {
            let shift = 64 - bits;
            ((val << shift) as i64) >> shift
        }
    };
    let insize = |slot: int4| -> int4 {
        op.get_in(slot)
            .and_then(|x| fd.vbank().get(x))
            .map(|x| x.get_size())
            .unwrap_or(0)
    };
    let ev = |slot: int4, budget: &mut i64| -> Option<uintb> {
        eval_guard_expr(fd, op.get_in(slot)?, offmap, v, budget)
    };
    match code {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => {
            ev(0, budget).map(|a| a & mask)
        }
        OpCode::CPUI_INT_SEXT => {
            let a = ev(0, budget)?;
            Some((sext(a, insize(0)) as uintb) & mask)
        }
        OpCode::CPUI_SUBPIECE => {
            let a = ev(0, budget)?;
            let shift = op
                .get_in(1)
                .and_then(|c| fd.vbank().get(c))
                .map(|c| c.get_offset())
                .unwrap_or(0);
            Some((a >> (shift * 8)) & mask)
        }
        OpCode::CPUI_INT_ADD => Some(ev(0, budget)?.wrapping_add(ev(1, budget)?) & mask),
        OpCode::CPUI_INT_SUB => Some(ev(0, budget)?.wrapping_sub(ev(1, budget)?) & mask),
        OpCode::CPUI_INT_MULT => Some(ev(0, budget)?.wrapping_mul(ev(1, budget)?) & mask),
        OpCode::CPUI_INT_AND => Some((ev(0, budget)? & ev(1, budget)?) & mask),
        OpCode::CPUI_INT_OR => Some((ev(0, budget)? | ev(1, budget)?) & mask),
        OpCode::CPUI_INT_XOR => Some((ev(0, budget)? ^ ev(1, budget)?) & mask),
        OpCode::CPUI_INT_NEGATE => Some((!ev(0, budget)?) & mask),
        OpCode::CPUI_INT_2COMP => Some(ev(0, budget)?.wrapping_neg() & mask),
        OpCode::CPUI_INT_LEFT => Some((ev(0, budget)? << (ev(1, budget)? & 63)) & mask),
        OpCode::CPUI_INT_RIGHT => Some(ev(0, budget)? >> (ev(1, budget)? & 63)),
        OpCode::CPUI_INT_EQUAL => Some((ev(0, budget)? == ev(1, budget)?) as uintb),
        OpCode::CPUI_INT_NOTEQUAL => Some((ev(0, budget)? != ev(1, budget)?) as uintb),
        OpCode::CPUI_INT_LESS => Some((ev(0, budget)? < ev(1, budget)?) as uintb),
        OpCode::CPUI_INT_LESSEQUAL => Some((ev(0, budget)? <= ev(1, budget)?) as uintb),
        OpCode::CPUI_INT_SLESS => {
            let (a, b) = (ev(0, budget)?, ev(1, budget)?);
            Some((sext(a, insize(0)) < sext(b, insize(1))) as uintb)
        }
        OpCode::CPUI_INT_SLESSEQUAL => {
            let (a, b) = (ev(0, budget)?, ev(1, budget)?);
            Some((sext(a, insize(0)) <= sext(b, insize(1))) as uintb)
        }
        OpCode::CPUI_INT_CARRY => {
            let (a, b) = (ev(0, budget)?, ev(1, budget)?);
            Some((a.checked_add(b).is_none() || (a.wrapping_add(b) & calc_mask(insize(0))) < a) as uintb)
        }
        OpCode::CPUI_INT_SBORROW => {
            let (a, b) = (ev(0, budget)?, ev(1, budget)?);
            let (sa, sb) = (sext(a, insize(0)), sext(b, insize(0)));
            Some((sa.checked_sub(sb).map(|d| d != sext((sa.wrapping_sub(sb)) as uintb, insize(0))).unwrap_or(true)) as uintb)
        }
        OpCode::CPUI_BOOL_AND => Some((ev(0, budget)? & ev(1, budget)?) & 1),
        OpCode::CPUI_BOOL_OR => Some((ev(0, budget)? | ev(1, budget)?) & 1),
        OpCode::CPUI_BOOL_XOR => Some((ev(0, budget)? ^ ev(1, budget)?) & 1),
        OpCode::CPUI_BOOL_NEGATE => Some((ev(0, budget)? & 1) ^ 1),
        OpCode::CPUI_MULTIEQUAL => {
            // A phi is only evaluable if every input agrees on the value.
            let mut acc: Option<uintb> = None;
            for s in 0..op.num_input() {
                let val = eval_guard_expr(fd, op.get_in(s)?, offmap, v, budget)? & mask;
                match acc {
                    None => acc = Some(val),
                    Some(p) if p == val => {}
                    Some(_) => return None,
                }
            }
            acc
        }
        _ => None,
    }
}

/// Pull a [`CircleRange`] back through a given PcodeOp (C++
/// `CircleRange::pullBack(PcodeOp*,Varnode**,bool)`, `rangeutil.cc:1022`).
///
/// The op's single unknown input is found (the other input, if any, must be a
/// constant); the range is pulled back through the op's primitive (via
/// [`CircleRange::pull_back_unary`]/[`CircleRange::pull_back_binary`]).  Returns
/// the input Varnode whose value range is now described by `rng`, or `None` if
/// the pull-back is not possible.  `usenzmask` intersects the input's NZMASK.
///
/// The op-coupled wrapper lives in `jumptable.rs` (not `rangeutil.rs`) because it
/// reads the function IR (`Funcdata`), which is above the value-set layer.
pub(crate) fn circlerange_pull_back(
    fd: &Funcdata,
    rng: &mut CircleRange,
    op: OpId,
    usenzmask: bool,
) -> Option<VarnodeId> {
    let opc = fd.obank().get(op).unwrap().code();
    let outsize = fd.obank().get(op).unwrap().get_out().map(|o| fd.vbank().get(o).unwrap().get_size()).unwrap_or(0);
    let numinput = fd.obank().get(op).unwrap().num_input();
    let res: VarnodeId;
    if numinput == 1 {
        res = fd.obank().get(op).unwrap().get_in(0).unwrap();
        if fd.vbank().get(res).unwrap().is_constant() {
            return None;
        }
        let insize = fd.vbank().get(res).unwrap().get_size();
        if !rng.pull_back_unary(opc, insize, outsize) {
            return None;
        }
    } else if numinput == 2 {
        // Find the non-constant varnode input, and slot. Make sure the second
        // input is constant.
        let mut slot = 0;
        let mut res_vn = fd.obank().get(op).unwrap().get_in(slot).unwrap();
        let mut constvn = fd.obank().get(op).unwrap().get_in(1 - slot).unwrap();
        if fd.vbank().get(res_vn).unwrap().is_constant() {
            slot = 1;
            constvn = res_vn;
            res_vn = fd.obank().get(op).unwrap().get_in(slot).unwrap();
            if fd.vbank().get(res_vn).unwrap().is_constant() {
                return None;
            }
        } else if !fd.vbank().get(constvn).unwrap().is_constant() {
            return None;
        }
        res = res_vn;
        let val = fd.vbank().get(constvn).unwrap().get_offset();
        let insize = fd.vbank().get(res).unwrap().get_size();
        if !rng.pull_back_binary(opc, val, slot, insize, outsize) {
            if usenzmask && opc == OpCode::CPUI_SUBPIECE && val == 0 {
                // If everything we are truncating is known to be zero, we may
                // still have a range.
                let mut msbset = mostsigbit_set(fd.vbank().get(res).unwrap().get_nz_mask());
                msbset = (msbset + 8) / 8;
                if outsize < msbset {
                    return None;
                } else {
                    // Keep the range but make the mask bigger.
                    rng.set_mask(kuna_base::address::calc_mask(insize));
                }
            } else {
                return None;
            }
        }
        // constMarkup: a symbol entry on the const is W6/symbol markup; the
        // recovery only needs the returned Varnode, so the markup is dropped.
    } else {
        return None;
    }

    if usenzmask {
        let mut nzrange = CircleRange::new_empty();
        let nz = JumpBasic::switch_nz_mask(fd, res);
        let sz = fd.vbank().get(res).unwrap().get_size();
        if !nzrange.set_nz_mask(nz, sz) {
            return Some(res);
        }
        rng.intersect(&nzrange);
        // If the intersect produces 2 pieces, the original range is preserved
        // and the pull-back still counts as successful.
    }
    Some(res)
}

/// Static helpers of the basic switch model (C++ `JumpBasic`, `jumptable.hh:374`).
///
/// The pure (graph-reading) static helpers of `JumpBasic` are ported and
/// tested here.  The full `JumpBasic` instance methods (`analyzeGuards`,
/// `findNormalized`, `recoverModel`, `buildAddresses`, ...) are ported as the
/// instance struct [`JumpBasicModel`] below.
pub struct JumpBasic;

impl JumpBasic {
    /// Do we prune in our depth-first search for the normalized switch variable
    /// (C++ `JumpBasic::isprune`, `jumptable.cc:425`).
    pub fn isprune(fd: &Funcdata, vn: VarnodeId) -> bool {
        let v = fd.vbank().get(vn).unwrap();
        if !v.is_written() {
            return true;
        }
        let op = v.get_def().unwrap();
        let o = fd.obank().get(op).unwrap();
        if o.is_call() || o.is_marker() {
            return true;
        }
        if o.num_input() == 0 {
            return true;
        }
        false
    }

    /// Is it possible for the given Varnode to be a switch variable?
    /// (C++ `JumpBasic::ispoint`, `jumptable.cc:437`).
    pub fn ispoint(fd: &Funcdata, vn: VarnodeId) -> bool {
        let v = fd.vbank().get(vn).unwrap();
        if v.is_constant() {
            return false;
        }
        if v.is_annotation() {
            return false;
        }
        if v.is_read_only() {
            return false;
        }
        true
    }

    /// Get the step/stride associated with the Varnode
    /// (C++ `JumpBasic::getStride`, `jumptable.cc:450`).
    pub fn get_stride(fd: &Funcdata, vn: VarnodeId) -> int4 {
        let mut mask = Self::switch_nz_mask(fd, vn);
        if (mask & 0x3f) == 0 {
            // Limit the maximum stride we can return
            return 32;
        }
        let mut stride = 1;
        while (mask & 1) == 0 {
            mask >>= 1;
            stride <<= 1;
        }
        stride
    }

    /// (kuna) The non-zero mask of `vn` as a switch value: all ones for an
    /// `x ^ x` not yet folded to zero ([`Self::is_self_xor`]), whose mask is its
    /// operand's, such as the stack address an x86 `xor eax,eax` clears, and
    /// says nothing of the values the switch variable steps through.
    pub(crate) fn switch_nz_mask(fd: &Funcdata, vn: VarnodeId) -> uintb {
        let v = fd.vbank().get(vn).unwrap();
        if Self::is_self_xor(fd, vn) {
            kuna_base::address::calc_mask(v.get_size())
        } else {
            v.get_nz_mask()
        }
    }

    /// (kuna) Is `vn` an `x ^ x` not yet folded to zero, through copies?
    fn is_self_xor(fd: &Funcdata, mut vn: VarnodeId) -> bool {
        for _ in 0..8 {
            let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
                return false;
            };
            match op.code() {
                OpCode::CPUI_INT_XOR => return op.get_in(0).is_some() && op.get_in(0) == op.get_in(1),
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => match op.get_in(0) {
                    Some(src) => vn = src,
                    None => return false,
                },
                _ => return false,
            }
        }
        false
    }

    /// Get maximum value associated with the given Varnode
    /// (C++ `JumpBasic::getMaxValue`, `jumptable.cc:513`).
    ///
    /// If the Varnode has a restricted range due to masking via INT_AND, returns
    /// that range's maximum; otherwise 0 (all possible values).
    pub fn get_max_value(fd: &Funcdata, vn: VarnodeId) -> uintb {
        let mut max_value: uintb = 0; // 0 indicates maximum possible value
        let v = fd.vbank().get(vn).unwrap();
        if !v.is_written() {
            return max_value;
        }
        let op = v.get_def().unwrap();
        let oc = fd.obank().get(op).unwrap().code();
        if oc == OpCode::CPUI_INT_AND {
            let constvn = fd.obank().get(op).unwrap().get_in(1).unwrap();
            let cv = fd.vbank().get(constvn).unwrap();
            if cv.is_constant() {
                max_value = coveringmask(cv.get_offset());
                max_value = max_value.wadd(1)
                    & kuna_base::address::calc_mask(fd.vbank().get(vn).unwrap().get_size());
            }
        } else if oc == OpCode::CPUI_MULTIEQUAL {
            // Its possible the AND is duplicated across multiple blocks
            let ninput = fd.obank().get(op).unwrap().num_input();
            let mut i = 0;
            while i < ninput {
                let subvn = fd.obank().get(op).unwrap().get_in(i).unwrap();
                if !fd.vbank().get(subvn).unwrap().is_written() {
                    break;
                }
                let and_op = fd.vbank().get(subvn).unwrap().get_def().unwrap();
                if fd.obank().get(and_op).unwrap().code() != OpCode::CPUI_INT_AND {
                    break;
                }
                let constvn = fd.obank().get(and_op).unwrap().get_in(1).unwrap();
                let cv = fd.vbank().get(constvn).unwrap();
                if !cv.is_constant() {
                    break;
                }
                if max_value < cv.get_offset() {
                    max_value = cv.get_offset();
                }
                i += 1;
            }
            if i == ninput {
                max_value = coveringmask(max_value);
                max_value = max_value.wadd(1)
                    & kuna_base::address::calc_mask(fd.vbank().get(vn).unwrap().get_size());
            } else {
                max_value = 0;
            }
        } else if let Some(top) = Self::cut_down(fd, vn).filter(|&top| top < 0xff) {
            max_value = top + 1;
        }
        max_value
    }

    /// (kuna) The highest value of `vn`, `x >> #n` or `x / #n`, given what `x` can hold.
    fn cut_down(fd: &Funcdata, vn: VarnodeId) -> Option<uintb> {
        let (x, op, by) = Self::cut_from(fd, vn)?;
        Self::cut_value(op, coveringmask(fd.vbank().get(x)?.get_nz_mask()), by)
    }

    /// (kuna) The `x`, the operation and the constant of `vn = x >> #n` or `x / #n`.
    fn cut_from(fd: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, OpCode, uintb)> {
        let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
        if op.code() == OpCode::CPUI_INT_ZEXT {
            return Self::cut_from(fd, op.get_in(0)?);
        }
        if !matches!(op.code(), OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_DIV) {
            return None;
        }
        let by = fd.vbank().get(op.get_in(1)?).filter(|by| by.is_constant())?.get_offset();
        Some((op.get_in(0)?, op.code(), by))
    }

    fn cut_value(op: OpCode, most: uintb, by: uintb) -> Option<uintb> {
        if op == OpCode::CPUI_INT_DIV { most.checked_div(by) } else { Some(most.checked_shr(by as u32).unwrap_or(0)) }
    }

    /// Return \b true if all array elements are the same Varnode
    /// (C++ `JumpBasic::duplicateVarnodes`, `jumptable.cc:1307`).
    pub fn duplicate_varnodes(arr: &[VarnodeId]) -> bool {
        let vn = arr[0];
        for &x in arr.iter().skip(1) {
            if x != vn {
                return false;
            }
        }
        true
    }

    /// Calculate the initial set of Varnodes that might be switch variables
    /// (C++ `JumpBasic::findDeterminingVarnodes`, `jumptable.cc:555`).
    ///
    /// Paths terminating at `op` (at input `slot`) are enumerated into the given
    /// [`PathMeld`], computing the Varnodes common to all paths.
    ///
    /// The walk reads the input tree of `op` directly.  A destroyed op has nulled
    /// inputs, so every dereference is an error rather than a panic: the caller
    /// abandons that table instead of taking down the run.
    pub fn find_determining_varnodes(
        fd: &mut Funcdata,
        path_meld: &mut PathMeld,
        op: OpId,
        slot: int4,
    ) -> KunaResult<()> {
        let stale = || KunaError::lowlevel("findDeterminingVarnodes: stale switch op");
        let mut path: Vec<PcodeOpNode> = Vec::new();
        let mut firstpoint = false; // Have not seen likely switch variable yet
        let mut walked_paths = 0;

        path.push(PcodeOpNode::new(op, slot));

        // Traverse through tree of inputs to final address.
        // C++ is `do { ... } while(path.size() > 1)`: the body runs once with
        // size 1, then continues only while size > 1. Modeled as a `loop` with a
        // bottom break when `path.len() <= 1`.
        loop {
            let node = *path.last().ok_or_else(stale)?;
            let curvn = fd
                .obank()
                .get(node.op)
                .ok_or_else(stale)?
                .get_in(node.slot)
                .ok_or_else(stale)?;
            if JumpBasic::isprune(fd, curvn) {
                walked_paths += 1;
                if walked_paths > MAX_DETERMINING_PATHS {
                    return Err(KunaError::lowlevel("findDeterminingVarnodes: too many paths to the switch op"));
                }
                // Here is a node of the tree
                if JumpBasic::ispoint(fd, curvn) {
                    // Is it a possible switch variable
                    if !firstpoint {
                        // If it is the first possible
                        path_meld.set_path(fd, &path); // Take the current path as the result
                        firstpoint = true;
                    } else {
                        // If we have already seen at least one possible
                        path_meld.meld(fd, &mut path);
                    }
                }

                path.last_mut().ok_or_else(stale)?.slot += 1;
                loop {
                    let last = *path.last().ok_or_else(stale)?;
                    let ninput = fd.obank().get(last.op).ok_or_else(stale)?.num_input();
                    if last.slot < ninput {
                        break;
                    }
                    path.pop();
                    if path.is_empty() {
                        break;
                    }
                    path.last_mut().ok_or_else(stale)?.slot += 1;
                }
            } else {
                // This varnode is not pruned
                let def = fd
                    .vbank()
                    .get(curvn)
                    .ok_or_else(stale)?
                    .get_def()
                    .ok_or_else(stale)?;
                path.push(PcodeOpNode::new(def, 0));
            }
            if path.len() <= 1 {
                break;
            }
        }
        if path_meld.empty() {
            // Never found a likely point, which means that it looks like the
            // address is uniquely determined but the constants/readonlys haven't
            // been collapsed
            let invn =
                fd.obank().get(op).ok_or_else(stale)?.get_in(slot).ok_or_else(stale)?;
            path_meld.set_single(op, invn);
        }
        Ok(())
    }
}

/// (kuna, `option switchsharedcase`) The result of walking the index path of a
/// loop-carried-base GCC PIC relative-offset jump table from the BRANCHIND to the
/// guarded load index: the rebuilt single-path meld nodes and the loop-invariant
/// base seeds to inject into emulation.
struct LoopCarriedWalk {
    /// The melded path (BRANCHIND-first), descending into each op's index input.
    path: Vec<PcodeOpNode>,
    /// Loop-invariant base varnodes and their resolved `.rodata` constant values.
    seeds: Vec<(VarnodeId, uintb)>,
}

/// The memory a flow-time model read to reach the rows the code dispatches
/// and to reach every row it emulated, collapsed, and the most loads it
/// performed for one row.
#[derive(Debug, Clone, PartialEq)]
struct RowLoads {
    entries: Vec<LoadTable>,
    reached: Vec<LoadTable>,
    depth: usize,
}

impl RowLoads {
    /// Whether `load` reads one of `tables`' entries.
    fn covers(tables: &[LoadTable], load: &LoadTable) -> bool {
        tables.iter().any(|row| {
            let span = (row.size as uintb).wrapping_mul(row.num as uintb);
            let delta = load.addr.get_offset().wrapping_sub(row.addr.get_offset());
            row.addr.get_space().map(|spc| spc.get_index())
                == load.addr.get_space().map(|spc| spc.get_index())
                && row.size == load.size
                && delta < span
                && delta % (row.size.max(1) as uintb) == 0
        })
    }
}

/// The rows of a flow-time table: each row's normalized value (`None` when
/// the row has no reversible value), its recovered destination, the memory
/// the flow-time model read to reach them (`None` when not recorded), and the
/// destinations of the switch's default block.  A model re-recovered against
/// the finished function must account for every row before it labels the
/// table.
struct LabelRows {
    values: Vec<Option<uintb>>,
    addresses: Vec<Address>,
    loads: Option<RowLoads>,
    default: Vec<Address>,
}

/// How a re-recovered model's variable labels the flow-time rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowMatch {
    /// A row, or a value the code may dispatch, contradicts the labels.
    Rejected,
    /// Every row and every value the code may dispatch agrees with them.
    Exact,
    /// As [`RowMatch::Exact`], except that some unlabelled value the code may
    /// dispatch reaches the default block, so the labels hold only while that
    /// block stays the default.
    ThroughDefault,
}

impl LabelRows {
    /// Pair `orig`'s values with the table, in the order `build_labels_basic`
    /// consumes them; rows past the end of its values have none.
    fn new(
        orig: &JumpBasicModel,
        addresses: &[Address],
        loads: Option<&RowLoads>,
    ) -> Option<LabelRows> {
        let mut jr = orig.jrange.as_ref()?.clone_box();
        let mut values = Vec::with_capacity(addresses.len());
        let mut more = jr.initialize_for_reading();
        while more && values.len() < addresses.len() {
            values.push(jr.is_reversible().then(|| jr.get_value()));
            more = jr.next().ok()?;
        }
        values.resize(addresses.len(), None);
        Some(LabelRows {
            values,
            addresses: addresses.to_vec(),
            loads: loads.cloned(),
            default: Vec::new(),
        })
    }

    /// These rows with `default` as the destinations of the default block.
    fn with_default(mut self, default: Vec<Address>) -> LabelRows {
        self.default = default;
        self
    }

    /// Whether a value whose emulation performed `loads` may be one the code
    /// dispatches.  Its last load, the entry its destination comes from, must
    /// be one a dispatched flow-time row read ([`JumpTable::kept_row_loads`]):
    /// in a full-width range, entries past the table end the sanity check
    /// found are not dispatched.  When its path has no more loads than a
    /// flow-time row, it starts at or after the flow-time variable, and each
    /// earlier load must read an entry some flow-time row read, kept or cut:
    /// an index past the flow-time range reads map entries no row read.  A
    /// longer path starts in front of the flow-time variable, where nothing
    /// was recorded.  Any value may be dispatched when that cannot be told (no
    /// flow-time loads were recorded, or it loads nothing).
    fn may_be_dispatched(&self, loads: &[LoadTable]) -> bool {
        let Some(rows) = self.loads.as_ref().filter(|rows| !rows.entries.is_empty()) else {
            return true;
        };
        let Some((last, before)) = loads.split_last() else {
            return true;
        };
        RowLoads::covers(&rows.entries, last)
            && (loads.len() > rows.depth
                || before.iter().all(|load| RowLoads::covers(&rows.reached, load)))
    }
}

// ---------------------------------------------------------------------------
// JumpBasicModel (the instance JumpBasic, jumptable.cc:1062-1786)
// ---------------------------------------------------------------------------

/// (kuna) The most ops evaluated to decide whether a table row passes a
/// guard ([`JumpBasicModel::row_dispatch`]).
const GUARD_EVALUATION_OPS: usize = 32;

/// The one destination `vn` holds where read-only memory decides it: the word
/// `vn` itself is, as C++ has it, or (kuna) a value computed from such words and
/// constants. The second is a table of offsets while flow has found one index
/// only, as before the back edges of a loop around the switch are decoded. A
/// computed value past the reach of a table's one address, as the table would
/// hold it ([`JumpBasicModel::destination`]), counts for nothing:
/// [`JumpTable::sanity_check`] would call it a thunk, whose jump prints with no
/// warning, though it can be the first case of a function over 64 KiB. Nor does a
/// word past that reach that names the function's own code: a thunk's names another
/// function.
fn fixed_destination(fd: &Funcdata, vn: VarnodeId, jump: OpId) -> KunaResult<Option<uintb>> {
    let (space, mask) = JumpBasicModel::destination_space(fd, jump);
    let jump = fd.obank().get(jump).unwrap().get_addr().get_offset();
    let local = |raw| {
        let dest = JumpBasicModel::destination(&space, mask, raw).get_offset();
        crate::kuna_constselectjump::kuna_destination_is_local(jump, dest)
    };
    let v = fd.vbank().get(vn).unwrap();
    if v.is_read_only() {
        let addr = Address::new(Rc::clone(v.get_space()), v.get_offset());
        let raw = fd.get_arch().get_load_image_value(&addr, v.get_size())?;
        let case = local(raw) || !crate::p2_lift::kuna_bytemaprows::own_code(fd, raw);
        return Ok(case.then_some(raw));
    }
    let mut emul = EmulateFunction::new(fd);
    emul.set_readonly_image_required(true);
    Ok(emul.evaluate_held(vn, GUARD_EVALUATION_OPS).filter(|&raw| local(raw)))
}

const MAX_DETERMINING_PATHS: usize = 1 << 20;

/// (kuna) The deepest op chain [`same_value`] compares.
const SAME_VALUE_DEPTH: u32 = 6;

/// (kuna) The most blocks [`GuardRecord::no_write_between`] walks back.
const NO_WRITE_BLOCKS: usize = 8;

/// (kuna) The most upstream index values
/// [`JumpBasicModel::narrow_readonly_selector_domain`] emulates: any 16-bit index.
const MAX_SELECTOR_INPUTS: uintb = 1 << 16;

/// (kuna) The most selector values per table slot a guard-bounded table
/// longer than `jumptablemax` may admit.  An index that is the selector reads
/// one slot per value; one derived from it (`x >> 8`) reads one slot for many
/// values, each of which would print as its own `case` label.
const GUARDED_VALUES_PER_SLOT: usize = 4;

/// (kuna) Whether `a` and `b` hold the same value: the same varnode, equal
/// constants, or outputs of the same pure op over inputs holding the same
/// values, at most `depth` ops deep.  Two LOADs through equal addresses are
/// taken to read the same value, as [`GuardRecord::value_match`] takes them.
fn same_value(fd: &Funcdata, a: VarnodeId, b: VarnodeId, depth: u32) -> bool {
    same_value_through(fd, a, b, depth, true)
}

/// (kuna) [`same_value`], comparing two LOADs only when `loads` is set.
fn same_value_through(fd: &Funcdata, a: VarnodeId, b: VarnodeId, depth: u32, loads: bool) -> bool {
    if a == b {
        return true;
    }
    let (Some(va), Some(vb)) = (fd.vbank().get(a), fd.vbank().get(b)) else {
        return false;
    };
    if va.get_size() != vb.get_size() {
        return false;
    }
    if va.is_constant() || vb.is_constant() {
        return va.is_constant() && vb.is_constant() && va.get_offset() == vb.get_offset();
    }
    let (Some(da), Some(db)) = (va.get_def(), vb.get_def()) else {
        return false;
    };
    let (Some(oa), Some(ob)) = (fd.obank().get(da), fd.obank().get(db)) else {
        return false;
    };
    depth > 0
        && oa.code() == ob.code()
        && EmulateFunction::is_pure(oa.code())
        && (loads || oa.code() != OpCode::CPUI_LOAD)
        && oa.num_input() == ob.num_input()
        && (0..oa.num_input()).all(|slot| match (oa.get_in(slot), ob.get_in(slot)) {
            (Some(x), Some(y)) => same_value_through(fd, x, y, depth - 1, loads),
            _ => false,
        })
}

/// (kuna `switchextent`) What [`JumpBasicModel::kuna_next_table_rows`] makes
/// of an unguarded table's rows.
enum NextTableRows {
    /// Keep the rows the earlier checks left.
    Keep,
    /// Keep this many leading rows.
    Cut(usize),
    /// Fail the check so the flow decodes the next functions and retries.
    Ask,
}

/// The basic jump-table model (C++ `JumpBasic`, the instance methods).
///
/// Recovers a straight-line index-range model for the switch: the normalized
/// switch variable (smallest reaching value range), the guard constraints, and
/// the emulation-driven address table.  Holds the recovered model state
/// (`jrange`/`pathMeld`/`selectguards`/`normalvn`/`switchvn`).
///
/// The structuring-only pieces (`foldInGuards`/`foldInOneGuard`/
/// `checkUnrolledGuard`, which need `BlockBasic::findMultiequal`/
/// `liftVerifyUnroll`/`noInterveningStatement`/`Funcdata::pushBranch`) and the
/// reverse-emulation label recovery (`backup2Switch`, TypeOp reverse eval) are
/// `// STUB(structuring/W6)` — recorded as losses; they are reached only at
/// label/guard-fold time, after the BRANCHIND addresses are recovered.
pub struct JumpBasicModel {
    /// Exact BRANCHIND operand of an emulated singleton, before word scaling
    /// and alignment. Its decoded address alone can lose selector bits.
    singleton_selector: std::cell::Cell<Option<uintb>>,
    /// The flow-time rows a late re-recovery must account for before its
    /// labels are trusted (set only by [`JumpTable::match_model`]).
    label_rows: Option<Rc<LabelRows>>,
    /// Whether the bounded switch variable could not label `label_rows`.  A
    /// model rejected for that reason is not followed by any other model
    /// ([`JumpTable::recover_model`]).
    rows_rejected: bool,
    /// Range of values for the (normalized) switch variable (C++ `jrange`).
    /// Boxed as a trait object so [`JumpValuesRangeDefault`] (model 2) fits.
    jrange: Option<Box<dyn JumpValues>>,
    /// Set of PcodeOps and Varnodes producing the final target addresses.
    path_meld: PathMeld,
    /// Any guards associated with the model (C++ `selectguards`).
    selectguards: Vec<GuardRecord>,
    /// (kuna `switchrunon`) The sanity check cut rows that ran on into other
    /// functions, so no cut row is dispatched.
    run_on: bool,
    /// (kuna `switchrunonguard`) The sanity check kept a set of values that
    /// is not a prefix of the range, so the table is built again from them.
    rebuild: bool,
    /// Position of the normalized switch Varnode within `pathMeld`.
    varnode_index: int4,
    /// Normalized switch Varnode (C++ `normalvn`).
    normalvn: Option<VarnodeId>,
    /// Unnormalized switch Varnode (C++ `switchvn`).
    switchvn: Option<VarnodeId>,
    /// `true` if \b this is model 2 (the [`JumpBasic2`] default-path extension).
    is_model2: bool,
    /// (model 2) The extra Varnode holding the default value (C++ `extravn`).
    extravn: Option<VarnodeId>,
    /// (model 2) The set of paths that produce non-default addresses.
    orig_path_meld: PathMeld,
    /// `true` if the owning JumpTable is marked partial (drives `usenzmask`).
    is_partial: bool,
    /// (kuna, `option switchsharedcase`) Loop-invariant Varnodes (the
    /// `lea .rodata` table base reaching the rebuilt meld through a loop-header
    /// `MULTIEQUAL`) and their resolved constant values, pre-seeded into the
    /// emulation before each `build_addresses` path walk.  Empty for every model
    /// the basic recovery handles directly.
    loop_carried_seeds: Vec<(VarnodeId, uintb)>,
}

impl JumpBasicModel {
    /// Construct an empty basic model (C++ `JumpBasic(JumpTable*)`).
    pub fn new() -> JumpBasicModel {
        JumpBasicModel {
            singleton_selector: Default::default(),
            label_rows: None,
            rows_rejected: false,
            run_on: false,
            rebuild: false,
            jrange: None,
            path_meld: PathMeld::new(),
            selectguards: Vec::new(),
            varnode_index: 0,
            normalvn: None,
            switchvn: None,
            is_model2: false,
            extravn: None,
            orig_path_meld: PathMeld::new(),
            is_partial: false,
            loop_carried_seeds: Vec::new(),
        }
    }

    /// Get the possible paths to the switch (C++ `getPathMeld`).
    pub fn get_path_meld(&self) -> &PathMeld {
        &self.path_meld
    }

    /// The normalized value iterator (C++ `getValueRange`).
    fn jrange(&self) -> &dyn JumpValues {
        &**self.jrange.as_ref().expect("JumpBasic: jrange not set")
    }

    /// Calculate the range of values in `vn` that direct control-flow to the
    /// switch (C++ `JumpBasic::calcRange`, `jumptable.cc:1136`).
    /// (kuna) Returns whether the range leaves out negative values that a signed check lets pass.
    fn calc_range(&self, fd: &Funcdata, vn: VarnodeId, rng: &mut CircleRange) -> bool {
        let stride;
        (*rng, stride) = Self::width_range(fd, vn);

        crate::kuna_switchguardrange::intersect(fd, &self.selectguards, vn, rng);
        self.cut_by_guard(fd, vn, stride, rng);

        // It may be assumed the switch value is positive; if the size is too big,
        // try only positive values.
        if rng.get_size() > 0x10000 {
            let sz = fd.vbank().get(vn).unwrap().get_size();
            let mut positive = CircleRange::new(0, (rng.get_mask() >> 1).wadd(1), sz, stride);
            positive.intersect(rng);
            if !positive.is_empty() {
                *rng = positive;
                crate::kuna_switchguardrange::intersect(fd, &self.selectguards, vn, rng);
                return true;
            }
        }
        false
    }

    /// (kuna) A check of `x` bounds the table of `x >> #n` as well: behind `x <= 0xb3`,
    /// `x >> 4` has 12 rows, not 16, and what follows the table is not read as more of them.
    fn cut_by_guard(&self, fd: &Funcdata, vn: VarnodeId, stride: int4, rng: &mut CircleRange) {
        if self.selectguards.is_empty() || JumpBasic::cut_down(fd, vn).is_none_or(|top| top >= 0xff) {
            return;
        }
        let Some((x, op, by)) = JumpBasic::cut_from(fd, vn) else { return };
        let mut checked = Self::width_range(fd, x).0;
        crate::kuna_switchguardrange::intersect(fd, &self.selectguards, x, &mut checked);
        if checked.is_empty() || checked.get_min() > checked.get_max() {
            return;
        }
        let Some(top) = JumpBasic::cut_value(op, checked.get_max(), by).filter(|&top| top < 0xff) else { return };
        let mut rows = CircleRange::new(0, top + 1, fd.vbank().get(vn).unwrap().get_size(), stride);
        rows.intersect(rng);
        if !rows.is_empty() {
            *rng = rows;
        }
    }

    /// The range `vn` can hold given only its size and known-zero bits, and
    /// its stride: the initial range of C++ `JumpBasic::calcRange`, before
    /// any guard is applied.
    fn width_range(fd: &Funcdata, vn: VarnodeId) -> (CircleRange, int4) {
        let v = fd.vbank().get(vn).unwrap();
        if v.is_constant() {
            (CircleRange::new_value(v.get_offset(), v.get_size()), 1)
        } else if v.is_written()
            && fd.obank().get(v.get_def().unwrap()).unwrap().is_bool_output()
        {
            (CircleRange::new(0, 2, 1, 1), 1) // Only 0 or 1 possible
        } else {
            let max_value = JumpBasic::get_max_value(fd, vn);
            let stride = JumpBasic::get_stride(fd, vn);
            (CircleRange::new(0, max_value, v.get_size(), stride), stride)
        }
    }

    /// Find the putative switch variable with the smallest reaching range (C++
    /// `JumpBasic::findSmallestNormal`, `jumptable.cc:1181`), among the common
    /// varnodes before `limit`.
    fn find_smallest_normal(&mut self, fd: &Funcdata, matchsize: uint4, limit: int4) {
        let mut rng = CircleRange::new_empty();
        self.varnode_index = 0;
        let vn0 = self.path_meld.get_varnode(0);
        self.calc_range(fd, vn0, &mut rng);
        let mut maxsize = rng.get_size();
        let op0 = self.path_meld.get_op(0);
        {
            let jr = self.jrange_range_mut();
            jr.set_range(rng.clone());
            jr.set_start_vn(vn0);
            if let Some(op0) = op0 {
                jr.set_start_op(op0);
            }
        }
        // Is a varnode nearer the branch masked? An extension or a second check may stand after the mask.
        let mut cut = JumpBasic::get_max_value(fd, vn0) != 0;
        let mut i: uint4 = 1;
        while (i as int4) < limit.min(self.path_meld.num_common_varnode()) {
            if maxsize == matchsize as uintb {
                return;
            }
            let vni = self.path_meld.get_varnode(i as int4);
            let assumed = self.calc_range(fd, vni, &mut rng);
            // (kuna) `x & 7` is known to have 8 rows, and `x <= 5` lets -1 pass, which is row 7.
            // A counter that a loop starts at 0 is not negative.
            let counter = fd.vbank().get(vni).and_then(|v| v.get_def()).and_then(|def| fd.obank().get(def)).is_some_and(|def| def.code() == OpCode::CPUI_MULTIEQUAL);
            let masked = assumed && !counter && cut;
            cut |= JumpBasic::get_max_value(fd, vni) != 0;
            let sz = rng.get_size();
            if sz < maxsize && !masked {
                // Don't accept a 1-byte switch var unless there is an explicit
                // guard or table lookup between the byte and the indirect jump.
                let vsize = fd.vbank().get(vni).unwrap().get_size();
                if sz != 256 || vsize != 1 || self.path_meld.is_load_in_path(fd, i as int4) {
                    self.varnode_index = i as int4;
                    maxsize = sz;
                    let earliest = self.path_meld.get_earliest_op(i as int4);
                    let jr = self.jrange_range_mut();
                    jr.set_range(rng.clone());
                    jr.set_start_vn(vni);
                    if let Some(op) = earliest {
                        jr.set_start_op(op);
                    }
                }
            }
            i += 1;
        }
    }

    /// (kuna) Does a guard of the switch, rather than the selector's width,
    /// bound the table to at most [`MAX_SELECTOR_INPUTS`] entries?  Such a
    /// table may pass `jumptablemax`; [`JumpTable::recover_addresses`] then
    /// caps its distinct destinations instead.
    fn guard_bounds_table(&self, fd: &Funcdata) -> bool {
        let size = self.jrange().get_size();
        let vn = self.path_meld.get_varnode(self.varnode_index);
        size <= MAX_SELECTOR_INPUTS && !self.selectguards.is_empty() && size < Self::width_range(fd, vn).0.get_size()
    }

    /// Mutable access to the base [`JumpValuesRange`] of `jrange` (both model 1
    /// `JumpValuesRange` and model 2 `JumpValuesRangeDefault` set the same base
    /// fields via `set_range`/`set_start_vn`/`set_start_op`).
    fn jrange_range_mut(&mut self) -> &mut dyn JumpValuesSetters {
        self.jrange
            .as_mut()
            .expect("JumpBasic: jrange not set")
            .as_setters_mut()
    }

    /// Analyze the guards (CBRANCHs) restricting the switch variable (C++
    /// `JumpBasic::analyzeGuards`, `jumptable.cc:1062`).
    fn analyze_guards(
        &mut self,
        fd: &mut Funcdata,
        rootbl: BlockId,
        pathout_in: int4,
        indirect: OpId,
    ) {
        let maxbranch = 2; // Maximum number of CBRANCHs to consider
        let maxpullback = 2;
        let usenzmask = !self.is_partial;
        self.selectguards.clear();

        let mut bl = rootbl;
        let mut pathout = pathout_in;
        for i in 0..maxbranch {
            let prevbl;
            let indpath;
            if pathout >= 0 && fd.bblocks_ref().block(bl).size_out() == 2 {
                prevbl = bl;
                // C++ `bl = prevbl->getOut(pathout)` is immediately reset to
                // `prevbl` by the `bl = prevbl` below; the intermediate value is
                // never read (dead in upstream too) — kept for provenance.
                indpath = pathout;
                pathout = -1;
            } else {
                pathout = -1; // Make sure not to use pathout next time around
                loop {
                    if fd.bblocks_ref().block(bl).size_in() != 1 {
                        if fd.bblocks_ref().block(bl).size_in() > 1 {
                            let recorded = self.selectguards.len();
                            self.check_unrolled_guard(fd, bl, maxpullback, usenzmask);
                            if self.selectguards.len() == recorded {
                                self.check_unrolled_guard_by_edge(fd, bl, maxpullback, usenzmask);
                            }
                        }
                        return;
                    }
                    let pb = fd.bblocks_ref().block(bl).get_in(0);
                    if fd.bblocks_ref().block(pb).size_out() != 1 {
                        // Possible to deviate from switch path in this block
                        break;
                    }
                    bl = pb; // back up to next block
                }
                prevbl = fd.bblocks_ref().block(bl).get_in(0);
                indpath = fd.bblocks_ref().block(bl).get_in_rev_index(0);
            }
            let cbranch = match fd.bb_op_tail(prevbl) {
                None => break,
                Some(c) => c,
            };
            if fd.obank().get(cbranch).unwrap().code() != OpCode::CPUI_CBRANCH {
                break;
            }
            if i != 0 {
                // Check that this CBRANCH isn't protecting some other switch.
                let otherbl = fd.bblocks_ref().block(prevbl).get_out(1 - indpath);
                if let Some(otherop) = fd.bb_op_tail(otherbl) {
                    if fd.obank().get(otherop).unwrap().code() == OpCode::CPUI_BRANCHIND
                        && otherop != indirect
                    {
                        break;
                    }
                }
            }
            let mut toswitchval = indpath == 1;
            if fd.obank().get(cbranch).unwrap().is_boolean_flip() {
                toswitchval = !toswitchval;
            }
            bl = prevbl;
            let mut vn = fd.obank().get(cbranch).unwrap().get_in(1).unwrap();
            let mut rng = CircleRange::new_bool(toswitchval);

            let indpathstore = if fd.bblocks_ref().block(prevbl).get_flip_path() {
                1 - indpath
            } else {
                indpath
            };
            self.selectguards.push(GuardRecord::new(
                fd, cbranch, cbranch, indpathstore, rng.clone(), vn, false,
            ));
            for _j in 0..maxpullback {
                if !fd.vbank().get(vn).unwrap().is_written() {
                    break;
                }
                let read_op = fd.vbank().get(vn).unwrap().get_def().unwrap();
                match circlerange_pull_back(fd, &mut rng, read_op, usenzmask) {
                    None => break,
                    Some(newvn) => vn = newvn,
                }
                if rng.is_empty() {
                    break;
                }
                self.selectguards.push(GuardRecord::new(
                    fd, cbranch, read_op, indpathstore, rng.clone(), vn, false,
                ));
            }
        }
    }

    /// Recover the normalized switch variable (C++ `JumpBasic::findNormalized`,
    /// `jumptable.cc:1222`).
    fn find_normalized(
        &mut self,
        fd: &mut Funcdata,
        rootbl: BlockId,
        pathout: int4,
        matchsize: uint4,
        maxtablesize: uint4,
        indirect: OpId,
    ) -> KunaResult<()> {
        self.analyze_guards(fd, rootbl, pathout, indirect);
        self.find_smallest_normal(fd, matchsize, self.path_meld.num_common_varnode());
        let sz = self.jrange().get_size();
        if sz > maxtablesize as uintb && self.path_meld.num_common_varnode() == 1 {
            // Check for jump through readonly variable.
            let vn = self.path_meld.get_varnode(0);
            if let Some(val) = fixed_destination(fd, vn, indirect)? {
                let vsize = fd.vbank().get(vn).unwrap().get_size();
                self.varnode_index = 0;
                let op0 = self.path_meld.get_op(0);
                let jr = self.jrange_range_mut();
                jr.set_range(CircleRange::new_value(val, vsize));
                jr.set_start_vn(vn);
                if let Some(op0) = op0 {
                    jr.set_start_op(op0);
                }
            }
        }
        Ok(())
    }

    /// Replace a loaded selector's full byte range with the values a bounded
    /// upstream index actually produces, but only when every direct or implicit
    /// load-image read is in global read-only, non-volatile memory. Without this
    /// proof, the current memory image may not describe future map values. The
    /// upstream index may range past `maxtablesize`: the map is as long as that
    /// range, but the table holds only the rows the map selects, so the index is
    /// bounded by [`MAX_SELECTOR_INPUTS`] emulations instead. A candidate stops
    /// as soon as its values cover the selector's whole range.
    fn narrow_readonly_selector_domain(&mut self, fd: &Funcdata, maxtablesize: uint4) {
        // Model 2 adds a separate default value outside its base range. It does
        // not use this model-1 recovery path, but keep the provenance constraint
        // explicit here so a future call site cannot discard that extra value.
        if self.is_model2 {
            return;
        }
        let selector_pos = self.varnode_index;
        let selector_vn = self.path_meld.get_varnode(selector_pos);
        let Some(selector) = fd.vbank().get(selector_vn) else {
            return;
        };
        if selector.get_size() != 1
            || !selector.is_written()
            || fd.vbank().get(selector_vn).and_then(|v| v.get_def())
                .and_then(|op| fd.obank().get(op))
                .is_none_or(|op| op.code() != OpCode::CPUI_LOAD)
        {
            return;
        }
        let selector_size = self.jrange().get_size();
        if selector_size <= 1 {
            return;
        }

        let mut remaining_budget = MAX_SELECTOR_INPUTS.max(maxtablesize as uintb);
        for pos in selector_pos + 1..self.path_meld.num_common_varnode() {
            let start_vn = self.path_meld.get_varnode(pos);
            let mut range = CircleRange::new_empty();
            self.calc_range(fd, start_vn, &mut range);
            let input_count = range.get_size();
            if range.is_empty() || input_count > remaining_budget {
                continue;
            }
            let Some(start_op) = self.path_meld.get_earliest_op(pos) else {
                continue;
            };

            let mut values = BTreeSet::new();
            let mut inputs = JumpValuesRange::new();
            inputs.set_range(range);
            inputs.set_start_vn(start_vn);
            inputs.set_start_op(start_op);
            let mut more = inputs.initialize_for_reading();
            let mut proven = more;
            while more {
                remaining_budget -= 1;
                let mut emul = EmulateFunction::new(fd);
                for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
                    emul.seed_varnode_value(seed_vn, seed_val);
                }
                emul.set_load_collect(true);
                emul.set_readonly_image_required(true);
                if emul
                    .emulate_path(inputs.get_value(), &self.path_meld, start_op, start_vn)
                    .is_err()
                {
                    proven = false;
                    break;
                }
                let Some(value) = emul.emulated_value(selector_vn) else {
                    proven = false;
                    break;
                };
                let Some(loads) = emul.take_loadpoints() else {
                    proven = false;
                    break;
                };
                if loads.is_empty() {
                    proven = false;
                    break;
                }
                values.insert(value & calc_mask(selector.get_size()));
                if values.len() as uintb >= selector_size {
                    proven = false;
                    break;
                }
                more = inputs.next().unwrap_or(false);
            }

            if proven && (values.len() as uintb) < selector_size {
                let Some(start_op) = self.path_meld.get_earliest_op(selector_pos) else {
                    return;
                };
                let mut exact = JumpValuesRange::new();
                exact.set_values(values.into_iter().collect());
                exact.set_start_vn(selector_vn);
                exact.set_start_op(start_op);
                self.jrange = Some(Box::new(exact));
                self.end_table_at_selector_map(fd, selector_vn);
                return;
            }
        }
        self.end_table_at_selector_map(fd, selector_vn);
    }

    /// (kuna) The bytes the selector's map occupies, as the first and last
    /// byte offsets in its space: the LOAD addresses at the two ends of the
    /// nearest upstream index range a guard bounds without wrapping.
    fn selector_map_extent(&self, fd: &Funcdata, selector_vn: VarnodeId) -> Option<(Rc<AddrSpace>, uintb, uintb)> {
        let load = fd.obank().get(fd.vbank().get(selector_vn)?.get_def()?)?;
        let ptr_vn = load.get_in(1)?;
        let space_index = fd.vbank().get(load.get_in(0)?)?.get_offset();
        let space = fd.get_arch().manage().get_space(i32::try_from(space_index).ok()?)?.clone();
        let last_byte = (fd.vbank().get(selector_vn)?.get_size() as uintb).checked_sub(1)?;
        for pos in self.varnode_index + 1..self.path_meld.num_common_varnode() {
            let start_vn = self.path_meld.get_varnode(pos);
            let (mut range, _) = Self::width_range(fd, start_vn);
            let unguarded = range.get_size();
            crate::kuna_switchguardrange::intersect(fd, &self.selectguards, start_vn, &mut range);
            if range.is_empty() || range.get_size() >= unguarded || range.get_min() > range.get_max() {
                continue;
            }
            let Some(start_op) = self.path_meld.get_earliest_op(pos) else {
                continue;
            };
            let address = |index: uintb| {
                let mut emul = EmulateFunction::new(fd);
                for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
                    emul.seed_varnode_value(seed_vn, seed_val);
                }
                emul.emulate_path(index, &self.path_meld, start_op, start_vn).ok()?;
                let raw = emul.emulated_value(ptr_vn)?;
                Some(AddrSpace::address_to_byte(raw, space.get_word_size()))
            };
            let (Some(a), Some(b)) = (address(range.get_min()), address(range.get_max())) else {
                continue;
            };
            let end = a.max(b).checked_add(last_byte)?;
            return Some((space, a.min(b), end));
        }
        None
    }

    /// (kuna) End the table at the selector value whose row would be read
    /// from the selector's own map: the map's bytes are selector values, not
    /// rows, so the table cannot continue through them. Used when the map's
    /// values could not be proven, which leaves the selector its whole range,
    /// and after a proof, whose index range may come from the index's width
    /// alone and read the bytes after a shorter map as map values. When no
    /// guard bounds the map's index, the map runs up from its base
    /// ([`crate::p2_lift::kuna_bytemaprows`]), and a row past the base ends
    /// the table only when it lands outside the function's own code and its
    /// bytes are all selector values below its own.
    fn end_table_at_selector_map(&mut self, fd: &Funcdata, selector_vn: VarnodeId) {
        let (space, first, last, exact) = match self.selector_map_extent(fd, selector_vn) {
            Some((space, first, last)) => (space, first, last, true),
            None => match crate::p2_lift::kuna_bytemaprows::map_base(fd, selector_vn) {
                Some((space, base)) => (space, base, uintb::MAX, false),
                None => return,
            },
        };
        let mut values = self.jrange().clone_box();
        let (Some(start_op), Some(start_vn)) = (values.get_start_op(), values.get_start_varnode()) else {
            return;
        };
        let own = |raw: &uintb| crate::p2_lift::kuna_bytemaprows::own_code(fd, *raw);
        let mut kept: int4 = 0;
        let mut entered = false;
        let mut more = values.initialize_for_reading();
        while more {
            let mut emul = EmulateFunction::new(fd);
            for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
                emul.seed_varnode_value(seed_vn, seed_val);
            }
            emul.set_load_collect(true);
            let value = values.get_value();
            let emulated = emul.emulate_path(value, &self.path_meld, start_op, start_vn);
            let loads = emul.take_loadpoints().unwrap_or_default();
            let reads_map = |row: &&LoadTable| {
                let start = row.addr.get_offset();
                let size = (row.size.max(1) as uintb).saturating_mul(row.num.max(1) as uintb);
                row.addr.get_space().is_some_and(|s| s.get_index() == space.get_index())
                    && start <= last
                    && start.saturating_add(size - 1) >= first
            };
            let in_map = loads.iter().any(|row| reads_map(&row));
            if entered && !in_map {
                return;
            }
            let map_row = || {
                !emulated.as_ref().is_ok_and(own)
                    && loads
                        .iter()
                        .filter(reads_map)
                        .all(|row| crate::p2_lift::kuna_bytemaprows::map_bytes(fd, row, value))
            };
            if in_map && (exact || kept == 0 || map_row()) {
                if kept > 0 {
                    self.jrange_range_mut().truncate(kept);
                }
                return;
            }
            if emulated.is_err() {
                return;
            }
            entered |= in_map;
            kept += 1;
            more = values.next().unwrap_or(false);
        }
    }

    /// Mark/unmark the model PcodeOps (C++ `JumpBasic::markModel`,
    /// `jumptable.cc:1272`).
    fn mark_model(&self, fd: &mut Funcdata, val: bool) {
        self.path_meld.mark_paths(fd, val, self.varnode_index);
        for guard in self.selectguards.iter() {
            if guard.get_branch().is_none() {
                continue;
            }
            if let Some(read_op) = guard.get_read_op() {
                if val {
                    fd.obank_mut().get_mut(read_op).unwrap().set_mark();
                } else {
                    fd.obank_mut().get_mut(read_op).unwrap().clear_mark();
                }
            }
        }
    }

    /// Mark the guard CBRANCHs that are truly part of the model (C++
    /// `JumpBasic::markFoldableGuards`, `jumptable.cc:1257`).
    fn mark_foldable_guards(&mut self, fd: &Funcdata) {
        let vn = self.path_meld.get_varnode(self.varnode_index);
        let mut bits_preserved = 0;
        let base_vn = GuardRecord::quasi_copy(fd, vn, &mut bits_preserved);
        for guard in self.selectguards.iter_mut() {
            if guard.value_match(fd, vn, base_vn, bits_preserved) == 0 || guard.is_unrolled() {
                guard.clear(); // Indicate this guard was not used / not folded
            }
        }
    }

    /// Check if the given Varnode flows only into \b this model (C++
    /// `JumpBasic::flowsOnlyToModel`, `jumptable.cc:1292`).
    fn flows_only_to_model(&self, fd: &Funcdata, vn: VarnodeId, trail_op: Option<OpId>) -> bool {
        for op in fd.descend_snapshot(vn) {
            if Some(op) == trail_op {
                continue;
            }
            if !fd.obank().get(op).unwrap().is_mark() {
                return false;
            }
        }
        true
    }

    /// (kuna) For incoming edge `slot` of block `bl`, walk back through any
    /// pure single-in / single-out "trampoline" blocks (an empty block or one
    /// ending in an unconditional BRANCH) to the nearest block ending in a
    /// CBRANCH guard.  Returns `(cbranch_op, toward_switch_outslot)` where
    /// `toward_switch_outslot` is the CBRANCH out-edge index whose path reaches
    /// `bl` (the upstream `getInRevIndex` of the edge leaving the guard).
    ///
    /// (kuna extension of upstream `checkCommonCbranch`, which peels exactly one
    /// level — x86 compilers frequently interpose a BRANCH thunk between the
    /// bound guard and the multi-entry dispatch block, as in
    /// `test_decompiling_abnormal_switch_case_case3`.)
    fn guard_cbranch_for_edge(fd: &Funcdata, bl: BlockId, slot: int4) -> Option<(OpId, int4)> {
        // `child` is the block on the chain that `cur` flows into (toward `bl`);
        // its rev-index gives the toward-switch out-slot of a CBRANCH `cur`.
        let mut child = bl;
        let mut child_revslot = slot;
        let mut cur = fd.bblocks_ref().block(bl).get_in(slot);
        // Cap the peel depth to keep the walk bounded.
        for _ in 0..4 {
            if let Some(t) = fd.bb_op_tail(cur) {
                if fd.obank().get(t)?.code() == OpCode::CPUI_CBRANCH {
                    // The toward-switch out-slot at `cur` is the rev-index of the
                    // edge (cur -> child) as recorded on `child`.
                    let outslot = fd.bblocks_ref().block(child).get_in_rev_index(child_revslot);
                    return Some((t, outslot));
                }
            }
            // Only peel pure trampolines: exactly one in, exactly one out.
            if fd.bblocks_ref().block(cur).size_in() != 1
                || fd.bblocks_ref().block(cur).size_out() != 1
            {
                return None;
            }
            child = cur;
            child_revslot = 0; // single-in: the only incoming edge
            cur = fd.bblocks_ref().block(cur).get_in(0);
        }
        None
    }

    /// Values of this PHI input on its own predecessor. A simplified guard
    /// can leave a COPY of its only possible constant on the incoming edge.
    fn guarded_input_range(
        fd: &Funcdata, block: BlockId, edge: int4, input: VarnodeId,
    ) -> Option<CircleRange> {
        let v = fd.vbank().get(input)?;
        let source = v.get_def().and_then(|id| fd.obank().get(id))
            .filter(|op| op.code() == OpCode::CPUI_COPY)
            .and_then(|op| op.get_in(0)).and_then(|vn| fd.vbank().get(vn)).unwrap_or(v);
        if source.is_constant() {
            return Some(CircleRange::new_value(source.get_offset(), v.get_size()));
        }
        let (branch, slot) = Self::guard_cbranch_for_edge(fd, block, edge)?;
        let guard = fd.obank().get(branch)?;
        let mut vn = guard.get_in(1)?;
        let mut range = CircleRange::new_bool((slot == 1) != guard.is_boolean_flip());
        for _ in 0..16 {
            if vn == input { return Some(range); }
            let def = fd.vbank().get(vn)?.get_def()?;
            vn = circlerange_pull_back(fd, &mut range, def, false)?;
        }
        None
    }

    /// (kuna, angr `test_decompiling_abnormal_switch_case_case3`) Check that all
    /// incoming edges of `bl` reach (through trampolines) a CBRANCH guard that
    /// selects the switch path in the same way (C++
    /// `JumpBasic::checkCommonCbranch`, `jumptable.cc:1322`, extended to peel
    /// single-in/single-out trampoline blocks).
    ///
    /// Each guard CBRANCH, in addition to flowing toward `bl`, must also flow to
    /// another block, and each boolean value must select the switch path in the
    /// same sense (same flip, same toward-switch out-slot).  Returns the per-edge
    /// boolean Varnode inputs to each CBRANCH (one per incoming edge, in edge
    /// order) and the toward-switch out-slot; otherwise `None`.  Gated by
    /// `option switchmultipred`.
    fn check_common_cbranch(fd: &Funcdata, bl: BlockId) -> Option<(Vec<VarnodeId>, int4, OpId)> {
        let size_in = fd.bblocks_ref().block(bl).size_in();
        if size_in < 2 {
            return None;
        }
        let mut var_array: Vec<VarnodeId> = Vec::new();
        let (op0, outslot0) = Self::guard_cbranch_for_edge(fd, bl, 0)?;
        let is_op_flip = fd.obank().get(op0)?.is_boolean_flip();
        var_array.push(fd.obank().get(op0)?.get_in(1)?); // boolean input to CBRANCH
        let first_cbranch = op0;
        for i in 1..size_in {
            let (op, outslot) = match Self::guard_cbranch_for_edge(fd, bl, i) {
                Some(p) => p,
                None => return None, // all edges must reach a CBRANCH guard
            };
            if fd.obank().get(op)?.is_boolean_flip() != is_op_flip {
                return None;
            }
            if outslot != outslot0 {
                return None; // boolean value must have some meaning
            }
            var_array.push(fd.obank().get(op)?.get_in(1)?);
        }
        Some((var_array, outslot0, first_cbranch))
    }

    /// (kuna) Are all elements of `arr` the same Varnode (C++
    /// `JumpBasic::duplicateVarnodes`, `jumptable.cc:1305`)?
    fn duplicate_varnodes(arr: &[VarnodeId]) -> bool {
        let first = match arr.first() {
            Some(v) => *v,
            None => return false,
        };
        arr.iter().all(|&v| v == first)
    }

    /// (kuna) If there exists a MULTIEQUAL PcodeOp in block `bl` that takes the
    /// given exact list of Varnodes as its inputs, return it (C++
    /// `BlockBasic::findMultiequal`, `block.cc:2801`).  Otherwise `None`.
    fn find_multiequal(fd: &Funcdata, bl: BlockId, var_array: &[VarnodeId]) -> Option<OpId> {
        let vn = *var_array.first()?;
        for op in fd.descend_snapshot(vn) {
            let o = fd.obank().get(op)?;
            if o.code() != OpCode::CPUI_MULTIEQUAL {
                continue;
            }
            if o.get_parent() != Some(bl) {
                continue;
            }
            if o.num_input() as usize != var_array.len() {
                continue;
            }
            let mut matched = true;
            for (i, &want) in var_array.iter().enumerate() {
                if o.get_in(i as int4) != Some(want) {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Some(op);
            }
        }
        None
    }

    /// (kuna) Pull each Varnode in `var_array` back through its defining op,
    /// requiring every element be defined by a PcodeOp with the same OpCode (and,
    /// for binary ops, the same constant in the non-`slot` input) — replacing the
    /// element with the input Varnode in `slot` (C++
    /// `BlockBasic::liftVerifyUnroll`, `block.cc:2850`).  Returns `true` if all
    /// the Varnodes are defined in the same way (and `var_array` was advanced).
    fn lift_verify_unroll(fd: &Funcdata, var_array: &mut [VarnodeId], slot: int4) -> bool {
        let vn0 = var_array[0];
        let v0 = match fd.vbank().get(vn0) {
            Some(v) => v,
            None => return false,
        };
        if !v0.is_written() {
            return false;
        }
        let op0 = v0.get_def().unwrap();
        let opc = match fd.obank().get(op0) {
            Some(o) => o.code(),
            None => return false,
        };
        // For a binary op, the non-`slot` input must be a constant (record it to
        // require the same constant on every path).
        let cvn: Option<VarnodeId> = if fd.obank().get(op0).unwrap().num_input() == 2 {
            let c = match fd.obank().get(op0).unwrap().get_in(1 - slot) {
                Some(c) => c,
                None => return false,
            };
            if !fd.vbank().get(c).map(|v| v.is_constant()).unwrap_or(false) {
                return false;
            }
            Some(c)
        } else {
            None
        };
        let new0 = match fd.obank().get(op0).unwrap().get_in(slot) {
            Some(v) => v,
            None => return false,
        };
        // Verify the remaining paths before mutating the array (upstream mutates
        // in place; we replicate that only after every check passes for an entry).
        for i in 1..var_array.len() {
            let vni = var_array[i];
            let vi = match fd.vbank().get(vni) {
                Some(v) => v,
                None => return false,
            };
            if !vi.is_written() {
                return false;
            }
            let opi = vi.get_def().unwrap();
            let oi = match fd.obank().get(opi) {
                Some(o) => o,
                None => return false,
            };
            if oi.code() != opc {
                return false;
            }
            if let Some(cvn) = cvn {
                let cvn2 = match oi.get_in(1 - slot) {
                    Some(c) => c,
                    None => return false,
                };
                let (c1, c2) = match (fd.vbank().get(cvn), fd.vbank().get(cvn2)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => return false,
                };
                if !c2.is_constant() {
                    return false;
                }
                if c1.get_size() != c2.get_size() {
                    return false;
                }
                if c1.get_offset() != c2.get_offset() {
                    return false;
                }
            }
            let newi = match oi.get_in(slot) {
                Some(v) => v,
                None => return false,
            };
            var_array[i] = newi;
        }
        var_array[0] = new0;
        true
    }

    /// (kuna, angr `test_decompiling_abnormal_switch_case_case3`) Check for a
    /// guard that has been unrolled across multiple blocks (C++
    /// `JumpBasic::checkUnrolledGuard`, `jumptable.cc:1355`).
    ///
    /// A guard calculation can be duplicated across multiple blocks that all
    /// branch to the basic block performing the final BRANCHIND.  In this case the
    /// switch variable is also duplicated across multiple Varnodes that are all
    /// inputs to a MULTIEQUAL whose output is used for the final BRANCHIND
    /// calculation.  This looks for that situation and creates a `GuardRecord`
    /// associated with the MULTIEQUAL output (so `calcRange` later intersects the
    /// bound range onto the melded switch variable and the table is bounded).
    ///
    /// Gated by `option switchmultipred` (default off / upstream byte-identical):
    /// when the gate is off the method is a no-op, exactly as the old STUB stub.
    fn check_unrolled_guard(
        &mut self,
        fd: &Funcdata,
        bl: BlockId,
        maxpullback: int4,
        usenzmask: bool,
    ) {
        if !fd.get_arch().switch_multi_pred {
            // STUB default: unrolled-guard detection stays off; upstream
            // byte-identical (the guard duplicated across predecessors is left
            // undetected exactly as before).
            return;
        }
        // The faithful upstream lockstep walk below records a GuardRecord on the
        // collapsed Varnode / MULTIEQUAL output only when the SAME guard is
        // duplicated across predecessors.  The x86 abnormal-switch shape has
        // semantically DIFFERENT per-path guards, so it records nothing here; the
        // `kuna_try_multipred_guard_table` fallback in `recoverModel` then bounds
        // the table by unioning the per-path guard prefixes across the dispatch
        // MULTIEQUAL instead.
        let (mut var_array, indpath, cbranch) = match Self::check_common_cbranch(fd, bl) {
            Some(v) => v,
            None => return,
        };
        let mut toswitchval = indpath == 1;
        if fd.obank().get(cbranch).unwrap().is_boolean_flip() {
            toswitchval = !toswitchval;
        }
        let mut rng = CircleRange::new_bool(toswitchval);
        // The guard CBRANCH's parent block records whether its out-edges were
        // flipped during structuring (C++ `cbranch parent block getFlipPath`).
        let cbranch_block = fd.obank().get(cbranch).unwrap().get_parent().unwrap();
        let indpathstore = if fd.bblocks_ref().block(cbranch_block).get_flip_path() {
            1 - indpath
        } else {
            indpath
        };
        // Upstream uses `readOp = cbranch` for every guard push: the inner
        // `PcodeOp *readOp = vn->getDef()` shadows it (a deliberate upstream
        // quirk), so the outer guard read-op is always the CBRANCH.  The shadowed
        // (inner) def op is only used for `getSlot` in `liftVerifyUnroll`.
        //
        // Upstream's lockstep machinery (`liftVerifyUnroll` requires every path's
        // guard to share an identical op chain) only fires when the SAME guard is
        // duplicated.  When that holds (a true unrolled copy), record the
        // GuardRecord on the collapsed Varnode / MULTIEQUAL output exactly as
        // upstream.  When it does NOT (the x86 abnormal-switch shape, where the
        // entry guard `count<=16` and the back-copy guard `count&7!=0` are
        // SEMANTICALLY DIFFERENT comparisons), the lockstep walk yields nothing;
        // the `kuna_try_multipred_guard_table` fallback in `recoverModel` then
        // unions the per-input bounds across the dispatch MULTIEQUAL instead.
        let read_op = cbranch;
        for _j in 0..maxpullback {
            if Self::duplicate_varnodes(&var_array) {
                self.selectguards.push(GuardRecord::new(
                    fd, cbranch, read_op, indpathstore, rng.clone(), var_array[0], true,
                ));
            } else if let Some(multi_op) = Self::find_multiequal(fd, bl, &var_array) {
                let out = fd.obank().get(multi_op).unwrap().get_out().unwrap();
                self.selectguards.push(GuardRecord::new(
                    fd, cbranch, read_op, indpathstore, rng.clone(), out, true,
                ));
            }
            let vn = var_array[0];
            if !fd.vbank().get(vn).unwrap().is_written() {
                break;
            }
            let def_op = fd.vbank().get(vn).unwrap().get_def().unwrap(); // inner (shadows readOp)
            let newvn = match circlerange_pull_back(fd, &mut rng, def_op, usenzmask) {
                Some(v) => v,
                None => break,
            };
            if rng.is_empty() {
                break;
            }
            // The slot the pulled-back Varnode occupies in its defining op (C++
            // `readOp->getSlot(vn)` where `readOp` is the inner def op).
            let slot = fd.obank().get(def_op).unwrap().get_slot(newvn);
            if !Self::lift_verify_unroll(fd, &mut var_array, slot) {
                break;
            }
        }
    }

    /// (kuna) Bound the MULTIEQUAL that merges the switch variable from the
    /// predecessors of `bl` when each predecessor ends in its own copy of the
    /// bound check, whatever its branch sense: the check on each incoming edge
    /// is pulled back to that edge's MULTIEQUAL input, and the output gets the
    /// union of the per-edge ranges.  Gated by `option switchmultipred`.
    fn check_unrolled_guard_by_edge(
        &mut self,
        fd: &Funcdata,
        bl: BlockId,
        maxpullback: int4,
        usenzmask: bool,
    ) {
        if !fd.get_arch().switch_multi_pred {
            return;
        }
        let size_in = fd.bblocks_ref().block(bl).size_in();
        let mut chains: Vec<Vec<(VarnodeId, CircleRange)>> = Vec::with_capacity(size_in as usize);
        let mut guard0 = None;
        for edge in 0..size_in {
            let Some((cbranch, outslot)) = Self::guard_cbranch_for_edge(fd, bl, edge) else {
                return;
            };
            let Some(op) = fd.obank().get(cbranch) else {
                return;
            };
            let Some(mut vn) = op.get_in(1) else {
                return;
            };
            let mut rng = CircleRange::new_bool((outslot == 1) != op.is_boolean_flip());
            let mut chain = Vec::new();
            for _ in 0..maxpullback {
                let Some(def) = fd.vbank().get(vn).and_then(|v| v.get_def()) else {
                    break;
                };
                match circlerange_pull_back(fd, &mut rng, def, usenzmask) {
                    Some(newvn) if !rng.is_empty() => vn = newvn,
                    _ => break,
                }
                chain.push((vn, rng.clone()));
            }
            if edge == 0 {
                let parent = op.get_parent().unwrap();
                let indpath = if fd.bblocks_ref().block(parent).get_flip_path() {
                    1 - outslot
                } else {
                    outslot
                };
                guard0 = Some((cbranch, indpath));
            }
            chains.push(chain);
        }
        let Some((cbranch, indpath)) = guard0 else {
            return;
        };
        for &(vn0, _) in &chains[0] {
            for op in fd.descend_snapshot(vn0) {
                let Some(multi) = fd.obank().get(op) else {
                    continue;
                };
                if multi.code() != OpCode::CPUI_MULTIEQUAL
                    || multi.get_parent() != Some(bl)
                    || multi.num_input() != size_in
                    || multi.get_in(0) != Some(vn0)
                {
                    continue;
                }
                let mut merged = CircleRange::new_empty();
                let covered = chains.iter().enumerate().all(|(edge, chain)| {
                    let input = multi.get_in(edge as int4);
                    chain
                        .iter()
                        .find(|(vn, _)| Some(*vn) == input)
                        .is_some_and(|(_, rng)| merged.circle_union(rng) == 0)
                });
                let Some(out) = multi.get_out() else {
                    continue;
                };
                if covered && !merged.is_empty() {
                    self.selectguards
                        .push(GuardRecord::new(fd, cbranch, cbranch, indpath, merged, out, true));
                    return;
                }
            }
        }
    }

    /// Recover details of the model from the BRANCHIND (C++
    /// `JumpBasic::recoverModel`, `jumptable.cc:1565`).
    ///
    /// (kuna) A normalized variable that cannot label the flow-time rows it is
    /// matched against goes through the same bound-recovery fallbacks as an
    /// unbounded one; when none applies the model is rejected with
    /// `rows_rejected` set.
    fn recover_model_basic(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) -> KunaResult<bool> {
        self.jrange = Some(Box::new(JumpValuesRange::new()));
        JumpBasic::find_determining_varnodes(fd, &mut self.path_meld, indop, 0)?;
        let parent = fd
            .obank()
            .get(indop)
            .and_then(|o| o.get_parent())
            .ok_or_else(|| KunaError::lowlevel("recoverModel: switch op has no parent block"))?;
        self.find_normalized(fd, parent, -1, matchsize, maxtablesize, indop)?;
        self.narrow_readonly_selector_domain(fd, maxtablesize);
        self.skip_stranding_variable(fd, indop, matchsize, maxtablesize);
        let unbounded = self.jrange().get_size() > maxtablesize as uintb && !self.guard_bounds_table(fd);
        let extent_can_bound = fd.get_arch().switch_extent
            && (fd.is_jumptable_recovery_on() || fd.kuna_extent_tables.is_some());
        let leaves_table = !unbounded && extent_can_bound && self.kuna_rows_leave_table(fd, indop);
        self.rows_rejected = !unbounded
            && !self.can_label_rows(fd, indop)
            && !self.label_by_deeper_variable(fd, indop, maxtablesize);
        if unbounded || leaves_table || self.rows_rejected {
            // (kuna) GH-9191: the basic model could not bound the table.  When
            // `option switchmodbound on`, look for a modulo/and-mask bound on the
            // LOAD-table index and re-bound the table to [0, N).
            if fd.get_arch().switch_modulo_bound
                && self.kuna_try_modulo_bound_table(fd, maxtablesize)
            {
                self.mark_foldable_guards(fd);
                return Ok(true);
            }
            // (kuna, angr `test_decompiling_missing_function_call`) When
            // `option switchguardbound on`, look for an out-of-band CBRANCH range
            // guard the guard analysis could not turn into a bound (e.g. a GCC
            // `sub LOW; ja DEFAULT` dispatch with the index spilled to the stack)
            // and re-bound the table to [0, N).
            if fd.get_arch().switch_guard_bound
                && self.kuna_try_guard_bound_table(fd, maxtablesize)
            {
                self.mark_foldable_guards(fd);
                return Ok(true);
            }
            // (kuna, angr `test_switch_case_shared_case_nodes_b2sum_digest`) When
            // `option switchsharedcase on`, handle the loop-carried-base GCC PIC
            // relative-offset table: the base register is a loop phi, so the meld
            // collapsed to the final `base + offset` add and the index guard never
            // bounded the table.  Rebuild the meld as a clean single path down to
            // the guarded load index and re-run findNormalized.
            if fd.get_arch().switch_shared_case
                && self.kuna_try_loop_carried_guard_table(fd, indop, matchsize, maxtablesize)?
            {
                self.mark_foldable_guards(fd);
                return Ok(true);
            }
            // (kuna, angr `test_decompiling_abnormal_switch_case_case3`) When
            // `option switchmultipred on`, the dispatch index is a MULTIEQUAL
            // whose bound is "unrolled" across multiple predecessor guards
            // (`checkUnrolledGuard` above recorded the per-edge guards but the
            // lockstep walk could not collapse them because the guards are
            // semantically different).  Union the per-input bounds across the
            // MULTIEQUAL and re-bound the table to [0, N).
            if fd.get_arch().switch_multi_pred
                && self.kuna_try_multipred_guard_table(fd, indop, maxtablesize)
            {
                self.mark_foldable_guards(fd);
                return Ok(true);
            }
            // (kuna `switchextent`) No guard at all: the table ends where the
            // function's next jump table begins (`kuna_switchextent.rs`).
            if (unbounded || leaves_table)
                && fd.get_arch().switch_extent
                && self.kuna_try_extent_bound_table(fd, indop, maxtablesize)
            {
                self.rows_rejected = false;
                self.mark_foldable_guards(fd);
                return Ok(true);
            }
            return Ok(false);
        }
        self.mark_foldable_guards(fd);
        Ok(true)
    }

    /// (kuna) GH-9191: bound a LOAD-table jump-table by a modulo/and-mask on its
    /// index when the basic model could not bound it (C++ header:
    /// `JumpBasic::kunaTryModuloBoundTable`).  Gated by `option switchmodbound`.
    ///
    /// Walks the melded path from the BRANCHIND toward the switch variable,
    /// allowing only the realigning ops `INT_ADD`/`INT_MULT`/`INT_LEFT`/
    /// `SUBPIECE`/`INT_ZEXT`/`INT_SEXT`/`INT_OR`/`COPY` (each with a constant
    /// other-input where binary), and a single table `LOAD`.  When it finds an
    /// `INT_REM`/`INT_SREM` by a constant `N` (resp. an `INT_AND` with a clean
    /// covering mask `mask`, bound `mask+1`) with `bound` in `[2, maxtablesize]`,
    /// it rebuilds the model so the index iterates over `[0, bound)`: the jrange
    /// start becomes the modulo/mask **result** varnode (the value is already in
    /// `[0, bound)` post-bound, so the bound op itself is skipped during
    /// emulation) and `varnodeIndex` points at it.
    ///
    /// Returns `true` if the table was re-bounded, `false` otherwise (the caller
    /// then declines the model exactly as before — upstream byte-identical when
    /// the gate is off, since this is only reached with the gate on).
    fn kuna_try_modulo_bound_table(&mut self, fd: &mut Funcdata, maxtablesize: uint4) -> bool {
        // Resolve a varnode to a constant value, tracing through a single
        // zero/sign-extension or copy (the SLEIGH lifter widens a small constant
        // divisor to the division width via INT_ZEXT/INT_SEXT).
        fn resolve_const(fd: &Funcdata, vn: VarnodeId) -> Option<uintb> {
            let v = fd.vbank().get(vn)?;
            if v.is_constant() {
                return Some(v.get_offset());
            }
            let def = v.get_def()?;
            let dop = fd.obank().get(def)?;
            match dop.code() {
                OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_COPY => {
                    let inv = dop.get_in(0)?;
                    let ivr = fd.vbank().get(inv)?;
                    if ivr.is_constant() {
                        Some(ivr.get_offset())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }

        // Scan the melded ops for the bounding op (INT_REM/INT_SREM/INT_AND).
        // The op_meld is in execution order from the BRANCHIND back; only the ops
        // strictly between the BRANCHIND and the bound participate, and they must
        // all be realigning ops or the single table LOAD.
        let num_ops = self.path_meld.num_ops();
        let mut load_seen = 0;
        let mut bound: Option<uintb> = None;
        let mut bound_out: Option<VarnodeId> = None;
        for i in 0..num_ops {
            let op = match self.path_meld.get_op(i) {
                Some(o) => o,
                None => continue,
            };
            let code = match fd.obank().get(op) {
                Some(o) => o.code(),
                None => return false,
            };
            match code {
                OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM => {
                    let divisor = match fd.obank().get(op).and_then(|o| o.get_in(1)) {
                        Some(d) => d,
                        None => return false,
                    };
                    let n = match resolve_const(fd, divisor) {
                        Some(n) => n,
                        None => return false, // non-constant modulus: cannot bound
                    };
                    bound = Some(n);
                    bound_out = fd.obank().get(op).and_then(|o| o.get_out());
                    break;
                }
                OpCode::CPUI_INT_AND => {
                    // A clean covering mask 0b0..01..1 (mask = bound-1) bounds the
                    // index to [0, mask+1).
                    let other = match fd.obank().get(op).and_then(|o| o.get_in(1)) {
                        Some(d) => d,
                        None => return false,
                    };
                    let m = match resolve_const(fd, other) {
                        Some(m) => m,
                        None => return false,
                    };
                    // Require a covering mask (all set bits contiguous from bit 0).
                    if m == 0 || (m & m.wadd(1)) != 0 {
                        return false;
                    }
                    bound = Some(m.wadd(1));
                    bound_out = fd.obank().get(op).and_then(|o| o.get_out());
                    break;
                }
                // Realigning ops the index calculation may pass through.
                OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_COPY
                | OpCode::CPUI_BRANCHIND => {}
                OpCode::CPUI_LOAD => {
                    load_seen += 1;
                    if load_seen > 1 {
                        return false; // only a single table LOAD is supported
                    }
                }
                // Any other op in the path means this is not a clean modulo/mask
                // LOAD-table dispatch — decline.
                _ => return false,
            }
        }

        let bound = match bound {
            Some(b) => b,
            None => return false,
        };
        // A single table LOAD must be in the path (this is a LOAD-table dispatch,
        // not a direct computed jump).
        if load_seen != 1 {
            return false;
        }
        // bound must be in [2, maxtablesize].
        if bound < 2 || bound > maxtablesize as uintb {
            return false;
        }
        let bound_out = match bound_out {
            Some(v) => v,
            None => return false,
        };
        // Locate the bound-result varnode in the common path: emulation will start
        // there with the index already reduced to [0, bound).
        let mut pos: int4 = -1;
        for i in 0..self.path_meld.num_common_varnode() {
            if self.path_meld.get_varnode(i) == bound_out {
                pos = i;
                break;
            }
        }
        if pos < 0 {
            return false; // bound result is not a common path varnode
        }
        // The op that consumes the bound result (the next op toward the BRANCHIND)
        // is the emulation start op.
        let startop = match self.path_meld.get_earliest_op(pos) {
            Some(o) => o,
            None => return false,
        };
        let vsize = match fd.vbank().get(bound_out) {
            Some(v) => v.get_size(),
            None => return false,
        };
        self.varnode_index = pos;
        let jr = self.jrange_range_mut();
        // [0, bound) over the bound-result width, step 1.
        jr.set_range(CircleRange::new(0, bound, vsize, 1));
        jr.set_start_vn(bound_out);
        jr.set_start_op(startop);
        true
    }

    fn kuna_bound_is_switched_off(&mut self, fd: &mut Funcdata, indop: OpId, maxtablesize: uint4) -> bool {
        let arch = fd.get_arch();
        let (modulo, guard, multi_pred) = (arch.switch_modulo_bound, arch.switch_guard_bound, arch.switch_multi_pred);
        !modulo && self.kuna_try_modulo_bound_table(fd, maxtablesize)
            || !guard && self.kuna_try_guard_bound_table(fd, maxtablesize)
            || !multi_pred && self.kuna_try_multipred_guard_table(fd, indop, maxtablesize)
    }

    fn kuna_try_extent_bound_table(&mut self, fd: &mut Funcdata, indop: OpId, maxtablesize: uint4) -> bool {
        let Some((table, stride, index)) = self.kuna_table_read(fd) else { return false };
        let Some(tables) = fd.kuna_extent_tables.clone() else {
            if fd.is_jumptable_recovery_on() {
                fd.kuna_later_wanted.set(Some(table));
            }
            return false;
        };
        if let Some(&cases) = tables.cases.get(&table) {
            return self.kuna_bound_index(fd, index, 0..cases, maxtablesize);
        }
        if let Some(next) = Self::kuna_next_table(fd, table, &tables.tables) {
            return self.kuna_bound_index(fd, index, 0..(next - table) / stride, maxtablesize);
        }
        let this_jump_unnamed = tables.tables.binary_search(&table).is_err();
        if tables.unnamed_jumps > usize::from(this_jump_unnamed)
            || self.kuna_bound_is_switched_off(fd, indop, maxtablesize)
        {
            return false;
        }
        let absolute = self.kuna_jumps_to_loaded_word(fd);
        let later = fd.kuna_later_tables.as_deref().map_or(&[][..], Vec::as_slice);
        let room = Self::kuna_next_table(fd, table, later)
            .filter(|_| !absolute)
            .map_or(uintb::from(maxtablesize), |next| ((next - table) / stride).min(uintb::from(maxtablesize)));
        if !self.kuna_bound_index(fd, index, 0..room, maxtablesize) {
            return false;
        }
        let Some(speculation) = Self::kuna_speculation(fd, &tables, table, stride) else { return false };
        let rows = self.kuna_emulated_rows(fd, indop);
        let cases = if absolute {
            speculation.cases_past_bias(&rows.collect::<Vec<_>>())
        } else {
            speculation.leading_cases(rows).map(|count| 0..count)
        };
        cases.is_some_and(|rows| {
            self.kuna_bound_index(fd, index, rows.start as uintb..rows.end as uintb, maxtablesize)
        })
    }

    fn kuna_jumps_to_loaded_word(&self, fd: &Funcdata) -> bool {
        (0..self.path_meld.num_ops())
            .filter_map(|i| self.path_meld.get_op(i))
            .filter_map(|op| fd.obank().get(op).map(|o| o.code()))
            .find(|code| !matches!(code, OpCode::CPUI_BRANCHIND | OpCode::CPUI_COPY))
            == Some(OpCode::CPUI_LOAD)
    }

    fn kuna_next_table(fd: &Funcdata, table: uintb, sorted: &[uintb]) -> Option<uintb> {
        let next = *sorted.get(sorted.partition_point(|&t| t <= table))?;
        let space = fd.get_address().get_space()?;
        let at = |offset| Address::new(Rc::clone(space), offset);
        fd.get_arch().in_section_of(&at(table), &at(next)).then_some(next)
    }

    fn kuna_speculation<'a>(
        fd: &'a Funcdata,
        extent: &'a crate::kuna_switchextent::ExtentTables,
        table: uintb,
        stride: uintb,
    ) -> Option<Speculation<'a, impl Fn(u64) -> Option<u64> + 'a, impl Fn(u64, u64) -> bool + 'a>> {
        let (arch, entry) = (fd.get_arch(), fd.get_address());
        let space = entry.get_space()?;
        let holder = arch.function_owner(entry)?;
        let owner = move |offset| {
            let at = Address::new(Rc::clone(space), offset);
            let is_code = offset < extent.decoded_to
                || arch.in_section_of(entry, &at) && arch.get_load_image_value(&at, 1).is_ok();
            holder(offset).filter(|_| is_code)
        };
        let at = move |offset| Address::new(Rc::clone(space), offset);
        let same_section = move |first, slot| arch.in_section_of(&at(first), &at(slot));
        Some(Speculation { entry: entry.get_offset(), table, stride, extent, owner, same_section })
    }

    fn kuna_emulated_rows<'a>(&'a self, fd: &'a Funcdata, indop: OpId) -> impl Iterator<Item = Option<uintb>> + 'a {
        let (space, mask) = Self::destination_space(fd, indop);
        let mut range = self.jrange().clone_box();
        let mut emul = EmulateFunction::new(fd);
        let mut more = range.initialize_for_reading();
        std::iter::from_fn(move || {
            if !more {
                return None;
            }
            let raw = range.get_start_op().zip(range.get_start_varnode()).and_then(|(op, vn)| {
                emul.emulate_path(range.get_value(), &self.path_meld, op, vn).ok()
            });
            more = range.next().unwrap_or(false);
            Some(raw.map(|raw| Self::destination(&space, mask, raw).get_offset()))
        })
    }

    fn kuna_selector_spans_a_byte(&self, fd: &Funcdata) -> bool {
        self.varnode_index < self.path_meld.num_common_varnode()
            && Self::width_range(fd, self.path_meld.get_varnode(self.varnode_index)).0.get_max()
                >= uintb::from(u8::MAX)
    }

    fn kuna_rows_leave_table(&self, fd: &Funcdata, indop: OpId) -> bool {
        if !self.unguarded(fd) || !self.kuna_selector_spans_a_byte(fd) {
            return false;
        }
        let Some((table, _, _)) = self.kuna_table_read(fd) else { return false };
        let mut range = self.jrange().clone_box();
        if !range.initialize_for_reading() {
            return false;
        }
        let (Some(op), Some(vn)) = (range.get_start_op(), range.get_start_varnode()) else { return false };
        let mut emul = EmulateFunction::new(fd);
        emul.set_load_collect(true);
        let first_is_readable = emul.emulate_path(range.get_value(), &self.path_meld, op, vn).is_ok();
        let slot = emul.take_loadpoints().and_then(|loads| loads.last().map(|load| load.addr.get_offset()));
        !first_is_readable
            || slot.is_some_and(|slot| slot < table)
            || self.kuna_emulated_rows(fd, indop).any(|row| row.is_none())
    }

    fn kuna_bound_index(
        &mut self,
        fd: &Funcdata,
        index: VarnodeId,
        values: std::ops::Range<uintb>,
        maxtablesize: uint4,
    ) -> bool {
        let count = values.end - values.start;
        if count < 2 || count > uintb::from(maxtablesize) {
            return false;
        }
        let Some(pos) = (0..self.path_meld.num_common_varnode()).find(|&i| self.path_meld.get_varnode(i) == index) else {
            return false;
        };
        let Some(startop) = self.path_meld.get_earliest_op(pos) else { return false };
        let Some(vsize) = fd.vbank().get(index).map(|v| v.get_size()) else { return false };
        if vsize < 8 && values.end > 1u64 << (8 * vsize) {
            return false;
        }
        self.varnode_index = pos;
        let jr = self.jrange_range_mut();
        jr.set_range(CircleRange::new(values.start, values.end, vsize, 1));
        jr.set_start_vn(index);
        jr.set_start_op(startop);
        true
    }

    /// (kuna, angr `test_decompiling_abnormal_switch_case_case3`) Bound a jump
    /// table whose dispatch index is a MULTIEQUAL fed from MULTIPLE predecessor
    /// blocks, each bounding the index with its OWN (possibly semantically
    /// different) guard CBRANCH -- the "abnormal switch case" / unrolled-guard
    /// shape.  Gated by `option switchmultipred`.
    ///
    /// Sibling of [`kuna_try_guard_bound_table`](Self::kuna_try_guard_bound_table);
    /// invoked from [`recover_model_basic`](Self::recover_model_basic) only after
    /// the normal model and the other extensions fail to bound the table
    /// (`jrange.size > maxtablesize`).  The single-predecessor guard walk in
    /// `analyzeGuards` short-circuited to `checkUnrolledGuard` at the multi-entry
    /// dispatch block, so no dominating guard bounded the table; the entry guard
    /// (`count <= 16`) and the back-copy guard (`count & 7 != 0`) live on
    /// different paths and meet only at the dispatch MULTIEQUAL.
    ///
    /// Strategy: locate the dispatch-index MULTIEQUAL `M` (a melded
    /// switch-variable candidate whose def is a MULTIEQUAL in the dispatch block).
    /// For each input `inK` of `M`, find the guarding CBRANCH on predecessor edge
    /// `K` (peeling trampoline blocks) and evaluate that guard as a function of
    /// `inK` (the free index `v`): the contiguous prefix `[0, N_K)` over which the
    /// guard's routing is constant (= its `v = 0` routing).  `M`'s reachable index
    /// set is the UNION of the per-path prefixes, so the table's exclusive bound is
    /// `N = max_K N_K` (the widest path -- here the entry guard's `[0, 17)` --
    /// dominates; the narrower back-copy paths feed a subset).  When `N in
    /// [2, maxtablesize]`, re-bind the table index to `[0, N)` on `M`; the existing
    /// image-base-relative readonly-LOAD table model then reads the `N` RVAs.  The
    /// bound is validated downstream: the table emulation reads exactly `N` RVA
    /// entries, so an over-bound would surface invalid switch targets.
    ///
    /// Returns `true` if the table was re-bound, `false` otherwise.
    fn kuna_try_multipred_guard_table(
        &mut self,
        fd: &Funcdata,
        indop: OpId,
        maxtablesize: uint4,
    ) -> bool {
        let cap = maxtablesize as uintb;

        // Find a melded switch-variable candidate whose def is a MULTIEQUAL (the
        // dispatch index joined across the predecessor paths), closest to the
        // table LOAD (lowest meld position).
        let mut found: Option<(VarnodeId, int4, OpId)> = None; // (M, pos, multiequal op)
        for pos in 0..self.path_meld.num_common_varnode() {
            let vn = self.path_meld.get_varnode(pos);
            let v = match fd.vbank().get(vn) {
                Some(v) => v,
                None => continue,
            };
            if !v.is_written() {
                continue;
            }
            let def = v.get_def().unwrap();
            if fd.obank().get(def).map(|o| o.code()) == Some(OpCode::CPUI_MULTIEQUAL) {
                found = Some((vn, pos, def));
                break;
            }
        }
        let (mvn, pos, multiop) = match found {
            Some(x) => x,
            None => return false,
        };

        // The MULTIEQUAL must live in the BRANCHIND's dispatch block so its input
        // slot `K` corresponds to incoming edge `K` of that block.
        let mblock = match fd.obank().get(multiop).and_then(|o| o.get_parent()) {
            Some(b) => b,
            None => return false,
        };
        let dispatch_block = match fd.obank().get(indop).and_then(|o| o.get_parent()) {
            Some(b) => b,
            None => return false,
        };
        if mblock != dispatch_block {
            return false;
        }
        let ninput = fd.obank().get(multiop).unwrap().num_input();
        if (ninput as int4) != fd.bblocks_ref().block(mblock).size_in() {
            return false;
        }

        // For each MULTIEQUAL input, evaluate its edge's guard as a function of
        // the input and take the per-path contiguous [0, N_K) prefix; the table
        // bound is the union (max) over paths.
        let mut union_bound: uintb = 0;
        for k in 0..ninput {
            let invn = match fd.obank().get(multiop).unwrap().get_in(k) {
                Some(v) => v,
                None => return false,
            };
            let (cbranch, _indslot) = match Self::guard_cbranch_for_edge(fd, mblock, k) {
                Some(p) => p,
                None => return false,
            };
            let cond = match fd.obank().get(cbranch).and_then(|o| o.get_in(1)) {
                Some(c) => c,
                None => return false,
            };
            // `offmap`: the MULTIEQUAL input is the free index `v` (offset 0).
            let mut offmap: BTreeMap<VarnodeId, uintb> = BTreeMap::new();
            offmap.insert(invn, 0);
            // Routing truth at v=0; the prefix [0, N_K) is the contiguous run of
            // `v` whose routing matches v=0's (where index 0 -- always a valid case
            // -- reaches the dispatch).  N_K = first v whose routing flips.
            let mut b0 = 4096i64;
            let sv = match eval_guard_expr(fd, cond, &offmap, 0, &mut b0) {
                Some(x) => x & 1,
                None => return false,
            };
            let mut nk: Option<uintb> = None;
            let mut v: uintb = 1;
            while v <= cap {
                let mut b = 4096i64;
                match eval_guard_expr(fd, cond, &offmap, v, &mut b) {
                    Some(cv) => {
                        if (cv & 1) != sv {
                            nk = Some(v);
                            break;
                        }
                    }
                    None => return false,
                }
                v += 1;
            }
            let nk = match nk {
                Some(n) => n,
                None => return false, // guard never flips within the cap
            };
            if nk > union_bound {
                union_bound = nk;
            }
        }
        if union_bound < 2 || union_bound > cap {
            return false;
        }

        // Re-bind the table index range to [0, union_bound) on the MULTIEQUAL
        // output `M`.
        let vsize = match fd.vbank().get(mvn) {
            Some(v) => v.get_size(),
            None => return false,
        };
        if vsize == 0 {
            return false;
        }
        let startop = match self.path_meld.get_earliest_op(pos) {
            Some(o) => o,
            None => return false,
        };
        self.varnode_index = pos;
        {
            let jr = self.jrange_range_mut();
            jr.set_range(CircleRange::new(0, union_bound, vsize, 1));
            jr.set_start_vn(mvn);
            jr.set_start_op(startop);
        }
        // (kuna) Log the recovery (standing requirement: "Log when it recovers the
        // table").  Only ever printed with `option switchmultipred on`, so it
        // never reaches the default datatest run.
        let addr = fd
            .obank()
            .get(indop)
            .map(|o| o.get_addr().clone())
            .unwrap_or_default();
        eprintln!(
            "[kuna switchmultipred] recovered multi-predecessor unrolled-guard jump \
             table at 0x{:x}: {} predecessor guards, union bound [0,{})",
            addr.get_offset(),
            ninput,
            union_bound,
        );
        true
    }

    /// (kuna, angr `test_decompiling_missing_function_call`) Bound a LOAD-table
    /// jumptable index by an out-of-band CBRANCH **range guard** the basic
    /// model's guard analysis could not turn into a bound.  Gated by
    /// `option switchguardbound`.
    ///
    /// Sibling of [`kuna_try_modulo_bound_table`](Self::kuna_try_modulo_bound_table):
    /// invoked from [`recover_model_basic`](Self::recover_model_basic) only after
    /// the normal model — and the modulo/and-mask extension — fail to bound the
    /// table (`jrange.size > maxtablesize`).  This is the case GCC's
    /// `switch (idx) { ... }` lowering produces when the dispatch is guarded by a
    /// `sub LOW; ja DEFAULT` range check (`idx <=u K`) that, on the early
    /// partial/truncated function jump-table recovery runs over, is still in
    /// unsimplified x86 flag form — so `circlerange_pull_back` cannot extract the
    /// `<= K` bound (the captured guard range stays full) — and where the switch
    /// variable is additionally spilled to the stack between the guard and the
    /// table load, so the guarded varnode never `value_match`es the normalized
    /// index.
    ///
    /// Strategy: walk each guard CBRANCH's boolean def-tree, collect unsigned
    /// range comparisons (`iv < K` / `iv <= K`) and equalities (`iv == K`) whose
    /// non-constant operand resolves — through value-preserving ops — to a meld
    /// common varnode `iv` (a switch-index candidate), derive the exclusive table
    /// bound `N` (`K+1` for an inclusive `<= K` test, i.e. when `iv == K` is also
    /// a switch-path value; `K` for a strict `< K`), and — when `N ∈
    /// [2, maxtablesize]` — re-bind the table index to `[0, N)` exactly as the
    /// modulo extension does (`jrange` start = `iv`, `varnodeIndex` = its meld
    /// position).  The normal `buildAddresses` emulation then enumerates the case
    /// targets.  Returns `true` iff a bound was installed; on any mismatch the
    /// `jrange` is left untouched and the caller declines exactly as before
    /// (gate-off path is therefore byte-identical to upstream).
    fn kuna_try_guard_bound_table(&mut self, fd: &mut Funcdata, maxtablesize: uint4) -> bool {
        // Phase 1 (read-only): find (index varnode, its meld position, bound).
        let mut found: Option<(VarnodeId, int4, uintb)> = None;
        let mut seen_branch: Vec<OpId> = Vec::new();
        for gi in 0..self.selectguards.len() {
            let br = match self.selectguards[gi].get_branch() {
                Some(b) => b,
                None => continue,
            };
            if seen_branch.contains(&br) {
                continue;
            }
            seen_branch.push(br);
            // The CBRANCH boolean condition is input slot 1.
            let cond = match fd.obank().get(br).and_then(|o| o.get_in(1)) {
                Some(c) => c,
                None => continue,
            };
            if let Some(hit) = self.scan_guard_tree(fd, cond, maxtablesize) {
                found = Some(hit);
                break;
            }
        }
        let (iv, pos, bound) = match found {
            Some(x) => x,
            None => return false,
        };

        // Phase 2 (mutate): re-bind the index range to [0, bound).
        let vsize = match fd.vbank().get(iv) {
            Some(v) => v.get_size(),
            None => return false,
        };
        if vsize == 0 {
            return false;
        }
        let startop = match self.path_meld.get_earliest_op(pos) {
            Some(o) => o,
            None => return false,
        };
        self.varnode_index = pos;
        let jr = self.jrange_range_mut();
        jr.set_range(CircleRange::new(0, bound, vsize, 1));
        jr.set_start_vn(iv);
        jr.set_start_op(startop);
        true
    }

    /// (kuna) Find a contiguous `[0, N)` switch-index bound a guard CBRANCH
    /// imposes, by EVALUATING the guard boolean as a function of a candidate
    /// index varnode (helper for [`kuna_try_guard_bound_table`]).
    ///
    /// The guard may be in unsimplified flag form and may reference, at the same
    /// (register-reused) storage, several SSA values linearly related to the
    /// index (e.g. the raw `getopt` result `m` and the normalized index
    /// `idx = m - 0x3f`).  Rather than pattern-match the comparison constants —
    /// which the simplifier may have re-expressed (`idx > 0x36` ⇒
    /// `idx > 0x35 && m != 0x75`) — we treat a candidate meld index varnode `iv`
    /// as a free variable `v`, evaluate the boolean for `v = 0, 1, …` (resolving
    /// sibling meld varnodes through a linear-offset map), and take `N` = the
    /// first `v` whose routing flips from `v = 0`'s.  GCC normalizes the table to
    /// start at index 0 (`sub LOW`), so the switch values form the prefix
    /// `[0, N)`.
    ///
    /// Returns `(index varnode, meld position, exclusive bound N)` with
    /// `N ∈ [2, maxtablesize]`, or `None` if no candidate yields a clean prefix.
    fn scan_guard_tree(
        &self,
        fd: &Funcdata,
        cond: VarnodeId,
        maxtablesize: uint4,
    ) -> Option<(VarnodeId, int4, uintb)> {
        // Collect candidate index positions: meld common varnodes appearing as a
        // comparison operand in the guard's boolean tree.
        let mut cand: BTreeSet<int4> = BTreeSet::new();
        let mut stack: Vec<VarnodeId> = vec![cond];
        let mut visited: BTreeSet<OpId> = BTreeSet::new();
        let mut budget = 64;
        while let Some(vn) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let v = match fd.vbank().get(vn) {
                Some(v) => v,
                None => continue,
            };
            if v.is_constant() || !v.is_written() {
                continue;
            }
            let def = match v.get_def() {
                Some(d) => d,
                None => continue,
            };
            if !visited.insert(def) {
                continue;
            }
            let op = fd.obank().get(def).unwrap();
            match op.code() {
                // Boolean / bit glue and value-preserving ops: descend.
                OpCode::CPUI_BOOL_AND
                | OpCode::CPUI_BOOL_OR
                | OpCode::CPUI_BOOL_XOR
                | OpCode::CPUI_BOOL_NEGATE
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_NEGATE
                | OpCode::CPUI_INT_2COMP
                | OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_MULTIEQUAL => {
                    for s in 0..op.num_input() {
                        if let Some(inv) = op.get_in(s) {
                            if !fd.vbank().get(inv).map(|x| x.is_constant()).unwrap_or(true) {
                                stack.push(inv);
                            }
                        }
                    }
                }
                // Comparisons: their meld operands are the index candidates.
                OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_CARRY
                | OpCode::CPUI_INT_SCARRY
                | OpCode::CPUI_INT_SBORROW => {
                    for s in 0..op.num_input() {
                        if let Some(inv) = op.get_in(s) {
                            if let Some((_, pos)) = self.resolve_to_meld(fd, inv) {
                                cand.insert(pos);
                            }
                        }
                    }
                }
                // Anything else terminates this branch of the walk.
                _ => {}
            }
        }

        // Try each candidate index, closest to the table LOAD first (the lowest
        // meld position).  The correct index is the one the guard bounds to a
        // contiguous switch prefix `[0, N)`.
        for &pos in cand.iter() {
            let iv = self.path_meld.get_varnode(pos);
            let offmap = self.build_offset_map(fd, iv);
            // The guard boolean's routing at the start of the prefix (`v = 0`).
            let mut b0 = 4096i64;
            let sv = match eval_guard_expr(fd, cond, &offmap, 0, &mut b0) {
                Some(x) => x & 1,
                None => continue,
            };
            // Scan upward for the first value whose routing flips: that is N.
            let cap = maxtablesize as uintb;
            let mut n: Option<uintb> = None;
            let mut v: uintb = 1;
            let mut ok = true;
            while v <= cap {
                let mut b = 4096i64;
                match eval_guard_expr(fd, cond, &offmap, v, &mut b) {
                    Some(cv) => {
                        if (cv & 1) != sv {
                            n = Some(v);
                            break;
                        }
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
                v += 1;
            }
            if !ok {
                continue;
            }
            if let Some(n) = n {
                if n >= 2 && n <= cap {
                    return Some((iv, pos, n));
                }
            }
        }
        None
    }

    /// (kuna) Build a linear-offset map `meld varnode -> off` such that the
    /// varnode's value equals `v + off` when the chosen index `iv` holds `v`
    /// (helper for [`scan_guard_tree`]).  Only constant-offset siblings reachable
    /// through a single `INT_ADD`/`INT_SUB` by a constant are mapped — exactly the
    /// register-reused relatives of the index (`m = idx + 0x3f`).
    ///
    /// [`scan_guard_tree`]: Self::scan_guard_tree
    fn build_offset_map(&self, fd: &Funcdata, iv: VarnodeId) -> BTreeMap<VarnodeId, uintb> {
        let mut map: BTreeMap<VarnodeId, uintb> = BTreeMap::new();
        map.insert(iv, 0);
        // x = INT_ADD/SUB(iv, c)  ->  off recorded on x.
        let add_const = |fd: &Funcdata, op: OpId| -> Option<(VarnodeId, uintb, bool)> {
            // Returns (non-const operand, const value, const_in_slot1).
            let o = fd.obank().get(op)?;
            let a = o.get_in(0)?;
            let b = o.get_in(1)?;
            let ca = fd.vbank().get(a)?.is_constant();
            let cb = fd.vbank().get(b)?.is_constant();
            if cb && !ca {
                Some((a, fd.vbank().get(b)?.get_offset(), true))
            } else if ca && !cb {
                Some((b, fd.vbank().get(a)?.get_offset(), false))
            } else {
                None
            }
        };
        let iv_def = fd.vbank().get(iv).and_then(|v| v.get_def());
        for i in 0..self.path_meld.num_common_varnode() {
            let x = self.path_meld.get_varnode(i);
            if x == iv {
                continue;
            }
            // Case A: x = iv + c  (x's def is INT_ADD/SUB on iv).
            if let Some(xd) = fd.vbank().get(x).and_then(|v| v.get_def()) {
                let code = fd.obank().get(xd).map(|o| o.code());
                if let Some((other, c, slot1)) = add_const(fd, xd) {
                    if other == iv {
                        let off = match code {
                            Some(OpCode::CPUI_INT_ADD) => c,
                            Some(OpCode::CPUI_INT_SUB) if slot1 => c.wrapping_neg(),
                            _ => {
                                continue;
                            }
                        };
                        map.entry(x).or_insert(off);
                        continue;
                    }
                }
            }
            // Case B: iv = x + c  (iv's def is INT_ADD/SUB on x)  ->  x = iv - c.
            if let Some(ivd) = iv_def {
                let code = fd.obank().get(ivd).map(|o| o.code());
                if let Some((other, c, slot1)) = add_const(fd, ivd) {
                    if other == x {
                        let off = match code {
                            Some(OpCode::CPUI_INT_ADD) => c.wrapping_neg(),
                            Some(OpCode::CPUI_INT_SUB) if slot1 => c,
                            _ => {
                                continue;
                            }
                        };
                        map.entry(x).or_insert(off);
                    }
                }
            }
        }
        map
    }

    /// (kuna) Resolve `vn` to a meld common varnode (and its position), tracing
    /// through value-preserving ops (helper for [`scan_guard_tree`]).
    ///
    /// [`scan_guard_tree`]: Self::scan_guard_tree
    fn resolve_to_meld(&self, fd: &Funcdata, mut vn: VarnodeId) -> Option<(VarnodeId, int4)> {
        for _ in 0..8 {
            for i in 0..self.path_meld.num_common_varnode() {
                if self.path_meld.get_varnode(i) == vn {
                    return Some((vn, i));
                }
            }
            let v = fd.vbank().get(vn)?;
            if !v.is_written() {
                return None;
            }
            let def = v.get_def()?;
            let op = fd.obank().get(def)?;
            match op.code() {
                OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT => {
                    vn = op.get_in(0)?;
                }
                OpCode::CPUI_SUBPIECE => {
                    // Only a zero-offset truncation preserves the low-index value.
                    let off = op.get_in(1).and_then(|c| fd.vbank().get(c)).map(|c| c.get_offset());
                    if off != Some(0) {
                        return None;
                    }
                    vn = op.get_in(0)?;
                }
                _ => return None,
            }
        }
        None
    }

    /// (kuna, angr `test_switch_case_shared_case_nodes_b2sum_digest`) Recover a
    /// GCC PIC relative-offset jump table whose table-base register is a
    /// loop-carried MULTIEQUAL.  Gated by `option switchsharedcase`.
    ///
    /// Third sibling of
    /// [`kuna_try_modulo_bound_table`](Self::kuna_try_modulo_bound_table) and
    /// [`kuna_try_guard_bound_table`](Self::kuna_try_guard_bound_table); invoked
    /// from [`recover_model_basic`](Self::recover_model_basic) only after the
    /// normal model — and the modulo and CBRANCH-guard extensions — fail to bound
    /// the table.
    ///
    /// The construct is `target = base + sext32(load4(base + idx*4))` where the
    /// `lea .rodata, base` is set **before** an enclosing (getopt) loop while the
    /// `BRANCHIND` is **inside** it.  The base reaches the jump through a
    /// loop-header phi and feeds *both* the load address and the final add, so
    /// `findDeterminingVarnodes` melds the two paths down to the single final
    /// `INT_ADD` and the normalized index — the value the out-of-band
    /// `cmp K; ja DEFAULT` guard bounds — never enters the meld.
    ///
    /// Strategy: walk the index path from the BRANCHIND input down through the
    /// realigning ops and the one table LOAD to the **index varnode** a guard
    /// bounds to `[0, N)`; collect the loop-invariant base operand(s) on the way
    /// and resolve each to its `lea .rodata` constant; rebuild the path-meld as a
    /// clean single path down to the index; pre-seed the base constants into the
    /// emulation; and re-run `findNormalized` so `findSmallestNormal` sizes the
    /// table at `N` (the guard now `value_match`es the meld index directly).  The
    /// normal `buildAddresses` emulation then reads the read-only table and
    /// enumerates the case targets.  `JumpBasic::sanityCheck` truncates/rejects if
    /// a mis-resolved base yields wild addresses, so a bad guess is self-limiting.
    ///
    /// Returns `Ok(true)` iff a bounded model was installed; on any mismatch the
    /// model state is restored and the caller declines exactly as before (the
    /// gate-off path is therefore byte-identical to upstream).
    fn kuna_try_loop_carried_guard_table(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) -> KunaResult<bool> {
        // Phase 1 (read-only): walk the index path, building a fresh single-path
        // meld and collecting the loop-invariant base seeds.
        let walk = match self.scan_loop_carried_index(fd, indop, maxtablesize) {
            Some(w) => w,
            None => return Ok(false),
        };

        // Save the model state so a failed re-bound restores cleanly.
        let saved_meld = self.path_meld.clone();
        let saved_index = self.varnode_index;
        let saved_seeds = std::mem::take(&mut self.loop_carried_seeds);

        // Phase 2 (mutate): install the rebuilt meld + base seeds, re-run the
        // normalization, and verify the table is now bounded.
        let mut new_meld = PathMeld::new();
        new_meld.set_path(fd, &walk.path);
        self.path_meld = new_meld;
        self.loop_carried_seeds = walk.seeds;

        let parent = fd.obank().get(indop).unwrap().get_parent().unwrap();
        // analyze_guards was already run in the original find_normalized; re-run it
        // against the rebuilt path so the guards are re-evaluated, then size.
        if let Err(e) = self.find_normalized(fd, parent, -1, matchsize, maxtablesize, indop) {
            self.path_meld = saved_meld;
            self.varnode_index = saved_index;
            self.loop_carried_seeds = saved_seeds;
            return Err(e);
        }
        if self.jrange().get_size() <= maxtablesize as uintb && self.jrange().get_size() >= 2 {
            // (kuna) Log the recovery (standing requirement: "Log when it recovers
            // the table").  Only ever printed with `option switchsharedcase on`, so
            // it never reaches the default datatest run.
            let addr = fd
                .obank()
                .get(indop)
                .map(|o| o.get_addr().clone())
                .unwrap_or_default();
            let base = self.loop_carried_seeds.first().map(|s| s.1).unwrap_or(0);
            eprintln!(
                "[kuna switchsharedcase] recovered loop-carried-base PIC jump table \
                 at 0x{:x}: base=0x{:x} entries={}",
                addr.get_offset(),
                base,
                self.jrange().get_size(),
            );
            return Ok(true);
        }

        // Re-bound did not size the table: restore and decline.
        self.path_meld = saved_meld;
        self.varnode_index = saved_index;
        self.loop_carried_seeds = saved_seeds;
        Ok(false)
    }

    /// (kuna) Walk the index path of a GCC PIC relative-offset table from the
    /// BRANCHIND input down to the guarded load index, building the single-path
    /// meld and collecting the loop-invariant base seeds (helper for
    /// [`kuna_try_loop_carried_guard_table`]).
    ///
    /// [`kuna_try_loop_carried_guard_table`]: Self::kuna_try_loop_carried_guard_table
    fn scan_loop_carried_index(
        &self,
        fd: &Funcdata,
        indop: OpId,
        maxtablesize: uint4,
    ) -> Option<LoopCarriedWalk> {
        let mut path: Vec<PcodeOpNode> = Vec::new();
        let mut seeds: Vec<(VarnodeId, uintb)> = Vec::new();
        let mut load_seen = 0;
        // The path starts at the BRANCHIND, descending into its input.
        let mut cur_op = indop;
        let mut cur_slot = 0;
        let mut budget = 32;
        loop {
            if budget == 0 {
                return None;
            }
            budget -= 1;
            path.push(PcodeOpNode::new(cur_op, cur_slot));
            let curvn = fd.obank().get(cur_op)?.get_in(cur_slot)?;

            // Is curvn an index a selectguard bounds to a clean [0, N) prefix?
            if let Some(n) = self.guard_bound_of(fd, curvn, maxtablesize) {
                // The walk ends at this index (it is the new meld tail).  Require
                // at least one LOAD on the path (a genuine table lookup) and a real
                // base seed (a relative-offset table, not a bare guarded index).
                if load_seen == 0 || n < 2 || seeds.is_empty() {
                    return None;
                }
                return Some(LoopCarriedWalk { path, seeds });
            }

            let v = fd.vbank().get(curvn)?;
            if v.is_constant() {
                return None;
            }
            let def = v.get_def()?;
            let dop = fd.obank().get(def)?;
            match dop.code() {
                // Unary value-/index-preserving ops: descend into in(0).
                OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_COPY
                | OpCode::CPUI_CAST => {
                    cur_op = def;
                    cur_slot = 0;
                }
                OpCode::CPUI_SUBPIECE => {
                    // Only a zero-offset truncation preserves the index value.
                    let off =
                        dop.get_in(1).and_then(|c| fd.vbank().get(c)).map(|c| c.get_offset());
                    if off != Some(0) {
                        return None;
                    }
                    cur_op = def;
                    cur_slot = 0;
                }
                // idx * stride: descend into the non-constant operand.
                OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT => {
                    let slot = self.nonconst_slot(fd, def)?;
                    cur_op = def;
                    cur_slot = slot;
                }
                // The table LOAD: descend into the address operand (in(1)).
                OpCode::CPUI_LOAD => {
                    load_seen += 1;
                    if load_seen > 1 {
                        return None; // a single table lookup only
                    }
                    cur_op = def;
                    cur_slot = 1;
                }
                // base + (idx-derived): one operand is the loop-invariant table
                // base (seed it), the other carries the index (descend).
                OpCode::CPUI_INT_ADD => {
                    let a = dop.get_in(0)?;
                    let b = dop.get_in(1)?;
                    let a_base = self.resolve_loop_invariant_base(fd, a, curvn);
                    let b_base = self.resolve_loop_invariant_base(fd, b, curvn);
                    let (idx_slot, base_vn, base_val) = match (a_base, b_base) {
                        // Exactly one operand is a loop-invariant base address.
                        (Some(bv), None) => (1, a, bv),
                        (None, Some(bv)) => (0, b, bv),
                        // Constant offset (the SLEIGH `lea base+disp` residue):
                        // descend into the non-constant operand, no seed.
                        _ => {
                            let aconst = fd.vbank().get(a).map(|x| x.is_constant()).unwrap_or(false);
                            let bconst = fd.vbank().get(b).map(|x| x.is_constant()).unwrap_or(false);
                            if aconst && !bconst {
                                cur_op = def;
                                cur_slot = 1;
                                continue;
                            } else if bconst && !aconst {
                                cur_op = def;
                                cur_slot = 0;
                                continue;
                            }
                            return None;
                        }
                    };
                    seeds.push((base_vn, base_val));
                    cur_op = def;
                    cur_slot = idx_slot;
                }
                _ => return None,
            }
        }
    }

    /// (kuna) The clean exclusive bound `N ∈ [2, maxtablesize]` a selectguard
    /// imposes on `vn` (`vn <=u K` with `vn == K` a switch-path value ⇒ `N = K+1`;
    /// `vn <u K` ⇒ `N = K`), or `None` if no guard bounds `vn` to a contiguous
    /// `[0, N)` prefix (helper for [`scan_loop_carried_index`]).
    ///
    /// A guard whose restricted Varnode `value_match`es `vn` and whose range is
    /// `[0, N)` (low bound 0, contiguous) sizes the table at `N`.
    ///
    /// [`scan_loop_carried_index`]: Self::scan_loop_carried_index
    fn guard_bound_of(&self, fd: &Funcdata, vn: VarnodeId, maxtablesize: uint4) -> Option<uintb> {
        let mut bits_preserved = 0;
        let base_vn = GuardRecord::quasi_copy(fd, vn, &mut bits_preserved);
        for guard in self.selectguards.iter() {
            if guard.get_branch().is_none() {
                continue;
            }
            if guard.value_match(fd, vn, base_vn, bits_preserved) == 0 {
                continue;
            }
            let rng = guard.get_range();
            // A contiguous prefix [0, N): the range minimum is 0 and the size is N.
            if rng.get_min() != 0 {
                continue;
            }
            let n = rng.get_size();
            if n >= 2 && n <= maxtablesize as uintb {
                return Some(n);
            }
        }
        None
    }

    /// (kuna) The single non-constant input slot of a binary op (helper for
    /// [`scan_loop_carried_index`]).
    ///
    /// [`scan_loop_carried_index`]: Self::scan_loop_carried_index
    fn nonconst_slot(&self, fd: &Funcdata, op: OpId) -> Option<int4> {
        let o = fd.obank().get(op)?;
        let a = o.get_in(0)?;
        let b = o.get_in(1)?;
        let aconst = fd.vbank().get(a).map(|x| x.is_constant()).unwrap_or(true);
        let bconst = fd.vbank().get(b).map(|x| x.is_constant()).unwrap_or(true);
        if aconst && !bconst {
            Some(1)
        } else if bconst && !aconst {
            Some(0)
        } else {
            None
        }
    }

    /// (kuna) If `vn` is the loop-carried table-base operand of the relative-offset
    /// jump table — a `lea .rodata` COPY-of-constant reaching the `INT_ADD` through
    /// COPY/CAST and one or more loop-header `MULTIEQUAL`s — return that constant;
    /// else `None` (helper for [`scan_loop_carried_index`]).
    ///
    /// The base register (`%rbp`) is established once before the enclosing loop but
    /// is reused for other values inside it, so the phi feeding the indirect jump
    /// merges the base with loop-variant values.  We therefore BFS the COPY/phi
    /// tree and collect every **read-only / load-image** constant reachable — these
    /// are the candidate `.rodata` table bases — descending through `INT_ADD`-by-
    /// constant residue along the way but **ignoring** branches that lead to
    /// non-invariant arithmetic (the alternate loop values).  The base is accepted
    /// only when exactly **one distinct** read-only constant is found and at least
    /// one branch was non-constant arithmetic we skipped is NOT required; the
    /// single-constant + read-only gate plus `JumpBasic::sanityCheck` (which
    /// rejects wild recovered targets) keeps a mis-identified operand from being
    /// seeded as a base.  The index operand's tree yields no read-only constant
    /// (it leads through a LOAD), so it never satisfies this.
    ///
    /// [`scan_loop_carried_index`]: Self::scan_loop_carried_index
    fn resolve_loop_invariant_base(
        &self,
        fd: &Funcdata,
        vn: VarnodeId,
        _avoid: VarnodeId,
    ) -> Option<uintb> {
        let spc = Rc::clone(fd.get_arch().manage().get_default_data_space()?);
        let is_rodata = |c: uintb| -> bool {
            let addr = Address::new(Rc::clone(&spc), c);
            fd.get_arch().get_load_image_value(&addr, 1).is_ok()
        };
        // BFS the COPY/CAST/MULTIEQUAL/ADD-const tree, collecting read-only
        // constant candidates; a non-invariant branch is simply not explored
        // further (it is an alternate loop value, not the base).
        let mut stack: Vec<VarnodeId> = vec![vn];
        let mut visited: BTreeSet<VarnodeId> = BTreeSet::new();
        let mut candidates: BTreeSet<uintb> = BTreeSet::new();
        let mut budget = 256;
        while let Some(cur) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if !visited.insert(cur) {
                continue;
            }
            let v = match fd.vbank().get(cur) {
                Some(v) => v,
                None => continue,
            };
            if v.is_constant() {
                let c = v.get_offset();
                if is_rodata(c) {
                    candidates.insert(c);
                }
                continue;
            }
            let def = match v.get_def() {
                Some(d) => d,
                None => continue,
            };
            let dop = fd.obank().get(def)?;
            match dop.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => {
                    if let Some(iv) = dop.get_in(0) {
                        stack.push(iv);
                    }
                }
                OpCode::CPUI_MULTIEQUAL => {
                    for s in 0..dop.num_input() {
                        if let Some(inv) = dop.get_in(s) {
                            if inv != cur {
                                stack.push(inv);
                            }
                        }
                    }
                }
                // `lea base+disp` SLEIGH residue: base reached through ADD-by-const.
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    if let Some(slot) = self.nonconst_slot(fd, def) {
                        if let Some(iv) = dop.get_in(slot) {
                            stack.push(iv);
                        }
                    }
                    // (a non-constant + non-constant add is a real address calc,
                    //  not the base — do not explore it.)
                }
                _ => {} // a non-invariant op: not part of the base chain
            }
        }
        // Exactly one distinct read-only base constant identifies the table base.
        if candidates.len() != 1 {
            return None;
        }
        let c = *candidates.iter().next().unwrap();
        // Re-confirm (cheap; the candidate already passed is_rodata).
        let addr = Address::new(spc, c);
        if fd.get_arch().get_load_image_value(&addr, 1).is_ok() {
            Some(c)
        } else {
            None
        }
    }

    /// Whether this model can label the flow-time rows it was asked to match,
    /// through their original values or through its own (true when it was not
    /// asked to match any).
    fn can_label_rows(&self, fd: &Funcdata, indop: OpId) -> bool {
        self.label_rows.as_ref().is_none_or(|rows| {
            self.reproduces_rows(fd, indop, rows) != RowMatch::Rejected
                || self.rebuilds_rows(fd, indop, rows)
        })
    }

    /// Whether the flow-time row values label this model's variable: every
    /// reversible row's value reaches that row's destination through this
    /// model's path, and no other value in this model's range that the code
    /// may dispatch ([`LabelRows::may_be_dispatched`]) reaches a row's
    /// destination printed as a labelled case (a mapped byte can match every
    /// row only through a repeated table entry).  An unlabelled value that
    /// reaches the default block is printed there.
    fn reproduces_rows(&self, fd: &Funcdata, indop: OpId, rows: &LabelRows) -> RowMatch {
        let mut jr = self.jrange().clone_box();
        if !jr.initialize_for_reading() || !jr.is_reversible() {
            return if rows.values.iter().all(Option::is_none) {
                RowMatch::Exact
            } else {
                RowMatch::Rejected
            };
        }
        let (Some(startop), Some(startvn)) = (jr.get_start_op(), jr.get_start_varnode()) else {
            return RowMatch::Rejected;
        };
        let mut emul = EmulateFunction::new(fd);
        for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
            emul.seed_varnode_value(seed_vn, seed_val);
        }
        let (spc, mask) = Self::destination_space(fd, indop);
        let labelled = rows.values.iter().zip(rows.addresses.iter()).all(|(val, addr)| match *val {
            None => true,
            Some(v) => emul
                .emulate_path(v, &self.path_meld, startop, startvn)
                .is_ok_and(|raw| Self::destination(&spc, mask, raw) == *addr),
        });
        if !labelled {
            return RowMatch::Rejected;
        }
        let values: BTreeSet<uintb> = rows.values.iter().flatten().copied().collect();
        let targets: BTreeSet<&Address> = rows.addresses.iter().collect();
        let mut result = RowMatch::Exact;
        loop {
            let v = jr.get_value();
            if !values.contains(&v) {
                let (Some(op), Some(vn)) = (jr.get_start_op(), jr.get_start_varnode()) else {
                    return RowMatch::Rejected;
                };
                emul.set_load_collect(true);
                let dest = emul
                    .emulate_path(v, &self.path_meld, op, vn)
                    .map(|raw| Self::destination(&spc, mask, raw));
                let loads = emul.take_loadpoints().unwrap_or_default();
                if let Ok(dest) = &dest {
                    if targets.contains(dest) && rows.may_be_dispatched(&loads) {
                        if !rows.default.contains(dest) {
                            return RowMatch::Rejected;
                        }
                        result = RowMatch::ThroughDefault;
                    }
                }
            }
            match jr.next() {
                Ok(true) => {}
                Ok(false) => return result,
                Err(_) => return RowMatch::Rejected,
            }
        }
    }

    /// For each of `jr`'s values from the `skip`-th on, whether the code may
    /// dispatch it: a value whose emulated path gives a guarded varnode a value
    /// outside its guard's range branches away before the switch.
    fn values_pass_guards(
        &self,
        fd: &Funcdata,
        mut jr: Box<dyn JumpValues>,
        skip: usize,
    ) -> Vec<bool> {
        let mut pass = Vec::new();
        let mut more = jr.initialize_for_reading();
        let mut index = 0;
        while more {
            if index >= skip {
                pass.push(self.value_passes_guards(fd, &*jr));
            }
            index += 1;
            more = jr.next().unwrap_or(false);
        }
        pass
    }

    /// Whether `jr`'s current value satisfies every guard whose varnode its
    /// emulated path computes (true when the path cannot be emulated).
    fn value_passes_guards(&self, fd: &Funcdata, jr: &dyn JumpValues) -> bool {
        let Some((Ok(_), emul)) = self.emulate_value(fd, jr) else {
            return true;
        };
        self.selectguards
            .iter()
            .filter(|guard| !guard.is_unrolled())
            .all(|guard| {
                let vn = guard.get_vn();
                match (emul.emulated_value(vn), fd.vbank().get(vn)) {
                    (Some(val), Some(v)) => guard
                        .get_range()
                        .contains_val(val & calc_mask(v.get_size())),
                    _ => true,
                }
            })
    }

    /// Emulate `jr`'s current value along the path: its raw destination, or
    /// the error that stopped the emulation, and the emulation itself.
    fn emulate_value<'a>(
        &self,
        fd: &'a Funcdata,
        jr: &dyn JumpValues,
    ) -> Option<(KunaResult<uintb>, EmulateFunction<'a>)> {
        let (startop, startvn) = (jr.get_start_op()?, jr.get_start_varnode()?);
        let mut emul = EmulateFunction::new(fd);
        for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
            emul.seed_varnode_value(seed_vn, seed_val);
        }
        let raw = emul.emulate_path(jr.get_value(), &self.path_meld, startop, startvn);
        Some((raw, emul))
    }

    /// The guards whose CBRANCH the normalized variable's range does not
    /// account for: every record of a CBRANCH none of whose records restricts
    /// that variable.  Values in the range may still branch away at them.
    fn unbounded_guards(&self, fd: &Funcdata) -> Vec<usize> {
        let Some(startvn) = self.jrange().get_start_varnode() else {
            return Vec::new();
        };
        let mut bits = 0;
        let base = GuardRecord::quasi_copy(fd, startvn, &mut bits);
        let bounding: Vec<OpId> = self
            .selectguards
            .iter()
            .filter(|guard| guard.value_match(fd, startvn, base, bits) != 0)
            .filter_map(|guard| guard.get_branch())
            .collect();
        (0..self.selectguards.len())
            .filter(|&index| {
                let guard = &self.selectguards[index];
                !guard.is_unrolled() && guard.get_branch().is_some_and(|b| !bounding.contains(&b))
            })
            .collect()
    }

    /// Each value's destination and whether the code dispatches it: a value
    /// whose path gives the varnode of one of `guards` a value outside that
    /// guard's range branches away before the switch, and may then have no
    /// destination, its path failing to emulate past that point.  `None`
    /// when the path of a value no guard sends away cannot be emulated.
    fn row_dispatch(
        &self,
        fd: &Funcdata,
        indop: OpId,
        guards: &[usize],
    ) -> Option<Vec<(Option<Address>, bool)>> {
        let (spc, mask) = Self::destination_space(fd, indop);
        let mut jr = self.jrange().clone_box();
        let mut rows = Vec::new();
        let mut more = jr.initialize_for_reading();
        while more {
            let (raw, mut emul) = self.emulate_value(fd, &*jr)?;
            let dispatched = self.passes_guards(fd, &mut emul, guards);
            match raw {
                Ok(raw) => rows.push((Some(Self::destination(&spc, mask, raw)), dispatched)),
                Err(_) if !dispatched => rows.push((None, false)),
                Err(_) => return None,
            }
            more = jr.next().ok()?;
        }
        Some(rows)
    }

    /// Whether the values `emul` computed pass every one of `guards` (true for
    /// a guard whose varnode it cannot evaluate).
    fn passes_guards(&self, fd: &Funcdata, emul: &mut EmulateFunction, guards: &[usize]) -> bool {
        guards.iter().all(|&index| {
            let guard = &self.selectguards[index];
            let vn = guard.get_vn();
            emul.evaluate_held(vn, GUARD_EVALUATION_OPS).is_none_or(|val| {
                let size = fd.vbank().get(vn).map_or(8, |v| v.get_size());
                guard.get_range().contains_val(val & calc_mask(size))
            })
        })
    }

    /// For each common varnode in front of the normalized variable, whether it
    /// is 1 or 2 bytes wide and holds, for some value the code dispatches past
    /// `guards`, a value with its sign bit set or one the path did not compute.
    /// A switch moved onto such a varnode, or onto one computed from it, may
    /// be printed through a signed `char` or `short` whose value differs.
    fn narrow_sign_values(&self, fd: &Funcdata, guards: &[usize]) -> Vec<bool> {
        let sizes: Vec<int4> = (0..self.varnode_index)
            .map(|i| fd.vbank().get(self.path_meld.get_varnode(i)).map_or(0, |v| v.get_size()))
            .collect();
        let mut signed = vec![false; sizes.len()];
        if !sizes.iter().any(|&size| size == 1 || size == 2) {
            return signed;
        }
        let mut jr = self.jrange().clone_box();
        let mut more = jr.initialize_for_reading();
        while more {
            let emul = self.emulate_value(fd, &*jr).map(|(_, emul)| emul);
            let dispatched = emul.map(|mut emul| (self.passes_guards(fd, &mut emul, guards), emul));
            for (i, &size) in sizes.iter().enumerate() {
                if size != 1 && size != 2 {
                    continue;
                }
                let vn = self.path_meld.get_varnode(i as int4);
                signed[i] |= match &dispatched {
                    Some((false, _)) => false,
                    Some((true, emul)) => emul
                        .emulated_value(vn)
                        .is_none_or(|value| (value >> (8 * size - 1)) & 1 == 1),
                    None => true,
                };
            }
            more = jr.next().unwrap_or(false);
        }
        signed
    }

    /// Whether the table built from `rows` ([`Self::row_dispatch`]) misses a
    /// destination the code dispatches to, or adds one it does not.  A table
    /// with a row that has no destination is not built at all.  Otherwise,
    /// when the sanity check cuts the table at a row the code does not
    /// dispatch, a dispatched row after it may reach a destination no kept
    /// row reaches, and a kept row the code does not dispatch may reach a
    /// destination no dispatched row reaches.
    fn rows_strand(fd: &Funcdata, rows: &[(Option<Address>, bool)]) -> bool {
        if rows.iter().all(|&(_, dispatched)| dispatched) {
            return false;
        }
        let Some(dests) = rows.iter().map(|(dest, _)| dest.clone()).collect::<Option<Vec<_>>>()
        else {
            return rows.iter().any(|&(_, dispatched)| dispatched);
        };
        let pass: Vec<bool> = rows.iter().map(|&(_, dispatched)| dispatched).collect();
        let kept = Self::reasonable_rows(fd, &dests);
        let kept_dests: BTreeSet<&Address> = dests[..kept].iter().collect();
        let kept_dispatched: BTreeSet<&Address> =
            (0..kept).filter(|&row| pass[row]).map(|row| &dests[row]).collect();
        let missed = pass.get(kept) == Some(&false)
            && (kept + 1..dests.len()).any(|row| pass[row] && !kept_dests.contains(&dests[row]));
        missed || (0..kept).any(|row| !pass[row] && !kept_dispatched.contains(&dests[row]))
    }

    /// Bound the normalized variable by one of `guards` whose varnode holds
    /// the same value as a common varnode before `limit` ([`same_value`]),
    /// as a reload of a map entry a guard checked does: the varnode closest
    /// to the previous choice.  Whether one was found.
    fn bound_by_guard(&mut self, fd: &Funcdata, limit: int4, guards: &[usize]) -> bool {
        for i in (0..limit).rev() {
            let vn = self.path_meld.get_varnode(i);
            for &index in guards {
                let guard = &self.selectguards[index];
                if !same_value(fd, vn, guard.get_vn(), SAME_VALUE_DEPTH) {
                    continue;
                }
                let mut rng = CircleRange::new_empty();
                self.calc_range(fd, vn, &mut rng);
                if rng.intersect(guard.get_range()) != 0 {
                    continue;
                }
                let earliest = self.path_meld.get_earliest_op(i);
                self.varnode_index = i;
                let jr = self.jrange_range_mut();
                jr.set_range(rng);
                jr.set_start_vn(vn);
                if let Some(op) = earliest {
                    jr.set_start_op(op);
                }
                return true;
            }
        }
        false
    }

    /// Move the normalized variable toward the BRANCHIND, to the smallest
    /// range in front of it, while its table strands rows
    /// ([`Self::rows_strand`]): a variable read through a map before the table
    /// enumerates map entries that a later guard sends away from the switch.
    /// Keeps the first choice unless a bounded variable closer to the
    /// BRANCHIND emulates every row, strands none, and can label the
    /// flow-time rows it is asked to match.  It stops at a variable that is,
    /// or is computed from, a narrow value at its sign bit
    /// ([`Self::narrow_sign_values`], [`Self::labels_reach_sign_bit`]).  The
    /// load image's read window is put back afterwards, so the rows it reads
    /// do not change what the table reads later.
    fn skip_stranding_variable(
        &mut self,
        fd: &Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) {
        let loader = fd.get_arch().loader.as_ref();
        let window = loader.and_then(|image| image.borrow().read_window());
        self.find_unstranded_variable(fd, indop, matchsize, maxtablesize);
        if let (Some(image), Some(offset)) = (loader, window) {
            image.borrow().restore_read_window(offset);
        }
    }

    /// The body of [`Self::skip_stranding_variable`].
    fn find_unstranded_variable(
        &mut self,
        fd: &Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) {
        if self.jrange().get_size() > maxtablesize as uintb {
            return;
        }
        let guards = self.unbounded_guards(fd);
        if guards.is_empty() {
            return;
        }
        let Some(original) = self.row_dispatch(fd, indop, &guards) else { return };
        if !Self::rows_strand(fd, &original) {
            return;
        }
        let index = self.varnode_index;
        let jrange = self.jrange().clone_box();
        let signed = self.narrow_sign_values(fd, &guards);
        let bounded = |model: &Self| (1..=maxtablesize as uintb).contains(&model.jrange().get_size());
        while self.varnode_index > 0 {
            let limit = self.varnode_index;
            self.find_smallest_normal(fd, matchsize, limit);
            if !bounded(self) {
                self.bound_by_guard(fd, limit, &guards);
            }
            if !bounded(self)
                || signed[self.varnode_index as usize..].contains(&true)
                || self.labels_reach_sign_bit(fd)
            {
                break;
            }
            let guards = self.unbounded_guards(fd);
            let Some(rows) = self.row_dispatch(fd, indop, &guards) else {
                break;
            };
            if rows.iter().all(|(dest, _)| dest.is_some())
                && !Self::rows_strand(fd, &rows)
                && self.can_label_rows(fd, indop)
            {
                return;
            }
        }
        self.varnode_index = index;
        self.jrange = Some(jrange);
        if original.iter().any(|(dest, _)| dest.is_none()) {
            self.exclude_guarded_rows(fd, &guards, &original);
        }
    }

    /// A map can send a value outside the image but guard the table load.
    /// When the map itself is unsafe as a selector, keep the original indices,
    /// including the ones after the hole. Only omit a row when the guard can
    /// be proved false without consulting writable memory or the missing row.
    fn exclude_guarded_rows(
        &mut self,
        fd: &Funcdata,
        guards: &[usize],
        rows: &[(Option<Address>, bool)],
    ) {
        let mut jr = self.jrange().clone_box();
        let Some(vn) = jr.get_start_varnode() else { return };
        let mut more = jr.initialize_for_reading();
        let mut kept = Vec::with_capacity(rows.len());
        for &(_, dispatched) in rows {
            if !more {
                return;
            }
            let index = jr.get_value();
            if dispatched {
                kept.push(index);
            } else {
                let mut proof = EmulateFunction::new(fd);
                proof.set_readonly_image_required(true);
                for &(seed, value) in &self.loop_carried_seeds {
                    proof.seed_varnode_value(seed, value);
                }
                proof.seed_varnode_value(vn, index);
                if self.passes_guards(fd, &mut proof, guards) {
                    return;
                }
            }
            let Ok(next) = jr.next() else { return };
            more = next;
        }
        if !more && !kept.is_empty() {
            self.set_exact_domain(kept);
        }
    }

    /// (kuna) Move the normalized variable away from the BRANCHIND, to the
    /// first variable behind it with a bounded range that labels the
    /// flow-time rows ([`Self::can_label_rows`]).  A guard on a reloaded map
    /// entry ([`GuardRecord::value_match`]) can make that entry the smallest
    /// range at a late re-recovery, while the flow-time rows were labelled by
    /// the selector in front of the map, whose own guard the re-recovery no
    /// longer finds.  Whether one was found; otherwise the model is unchanged.
    fn label_by_deeper_variable(&mut self, fd: &Funcdata, indop: OpId, maxtablesize: uint4) -> bool {
        let index = self.varnode_index;
        let jrange = self.jrange().clone_box();
        for i in index + 1..self.path_meld.num_common_varnode() {
            let vn = self.path_meld.get_varnode(i);
            let mut rng = CircleRange::new_empty();
            self.calc_range(fd, vn, &mut rng);
            if !(1..=maxtablesize as uintb).contains(&rng.get_size()) {
                continue;
            }
            let earliest = self.path_meld.get_earliest_op(i);
            self.varnode_index = i;
            let jr = self.jrange_range_mut();
            jr.set_range(rng);
            jr.set_start_vn(vn);
            if let Some(op) = earliest {
                jr.set_start_op(op);
            }
            if self.can_label_rows(fd, indop) {
                return true;
            }
        }
        self.varnode_index = index;
        self.jrange = Some(jrange);
        false
    }

    /// Whether a switch over the normalized variable may label a case with a
    /// value at the sign bit of a 1- or 2-byte variable: the normalized
    /// variable, or one it extends or offsets by a constant on the path, as
    /// [`Self::find_unnormalized_basic`] may pick it.  Such a variable may be
    /// printed signed, and its unsigned label would then never match.
    fn labels_reach_sign_bit(&self, fd: &Funcdata) -> bool {
        let normal = self.path_meld.get_varnode(self.varnode_index);
        let mut walk = vec![normal];
        for i in self.varnode_index + 1..self.path_meld.num_common_varnode() {
            let next = self.path_meld.get_varnode(i);
            let Some(op) = walk
                .last()
                .and_then(|&vn| fd.vbank().get(vn))
                .and_then(|v| v.get_def())
                .and_then(|op| fd.obank().get(op))
            else {
                break;
            };
            let Some(slot) = (0..op.num_input()).find(|&slot| op.get_in(slot) == Some(next)) else {
                break;
            };
            let extends_or_offsets = match op.code() {
                OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => true,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => op
                    .get_in(1 - slot)
                    .and_then(|other| fd.vbank().get(other))
                    .is_some_and(|other| other.is_constant()),
                _ => false,
            };
            if !extends_or_offsets {
                break;
            }
            walk.push(next);
        }
        let narrow: Vec<(VarnodeId, int4)> = walk
            .into_iter()
            .filter_map(|vn| fd.vbank().get(vn).map(|v| (vn, v.get_size())))
            .filter(|&(_, size)| size == 1 || size == 2)
            .collect();
        if narrow.is_empty() {
            return false;
        }
        let mut jr = self.jrange().clone_box();
        let mut more = jr.initialize_for_reading();
        while more {
            let value = jr.get_value();
            if narrow.iter().any(|&(vn, size)| {
                Self::backup_value(fd, normal, vn, value)
                    .is_ok_and(|label| (label >> (8 * size - 1)) & 1 == 1)
            }) {
                return true;
            }
            more = jr.next().unwrap_or(false);
        }
        false
    }

    /// Whether this model's own values rebuild the flow-time table row for row.
    fn rebuilds_rows(&self, fd: &Funcdata, indop: OpId, rows: &LabelRows) -> bool {
        let mut addresses = Vec::new();
        self.build_addresses_basic(fd, indop, &mut addresses, None, None).is_ok()
            && addresses == rows.addresses
    }

    /// The space of `indop`'s destinations and the function-pointer
    /// alignment mask applied to each.
    fn destination_space(fd: &Funcdata, indop: OpId) -> (Rc<AddrSpace>, uintb) {
        let mut mask: uintb = !0u64;
        let bit = fd.get_arch().funcptr_align;
        if bit != 0 {
            mask = (mask >> bit) << bit;
        }
        let spc = Rc::clone(fd.obank().get(indop).unwrap().get_addr().get_space().unwrap());
        (spc, mask)
    }

    /// The destination address for an emulated path value.
    fn destination(spc: &Rc<AddrSpace>, mask: uintb, raw: uintb) -> Address {
        let addr = AddrSpace::address_to_byte(raw, spc.get_word_size()) & mask;
        Address::new(Rc::clone(spc), addr)
    }

    /// Build the explicit address table by emulating the switch calculation for
    /// each value in `jrange` (C++ `JumpBasic::buildAddresses`,
    /// `jumptable.cc:1588`).
    fn build_addresses_basic(
        &self,
        fd: &Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        mut loadpoints: Option<&mut Vec<LoadTable>>,
        mut loadcounts: Option<&mut Vec<int4>>,
    ) -> KunaResult<Option<uintb>> {
        addresstable.clear();
        let mut emul = EmulateFunction::new(fd);
        emul.set_load_collect(loadpoints.is_some());
        // (kuna, `option switchsharedcase`) Pre-seed any loop-invariant base
        // varnode the rebuilt meld reads through a loop-header MULTIEQUAL; it
        // cannot be read from the load image (it lives in a register space).
        for &(seed_vn, seed_val) in self.loop_carried_seeds.iter() {
            emul.seed_varnode_value(seed_vn, seed_val);
        }

        let (spc, mask) = Self::destination_space(fd, indop);

        let mut jr = self.jrange().clone_box();
        let mut notdone = jr.initialize_for_reading();
        let mut last_raw = None;
        while notdone {
            let val = jr.get_value();
            let startop = jr
                .get_start_op()
                .ok_or_else(|| KunaError::lowlevel("buildAddresses: no start op"))?;
            let startvn = jr
                .get_start_varnode()
                .ok_or_else(|| KunaError::lowlevel("buildAddresses: no start vn"))?;
            let raw = emul.emulate_path(val, &self.path_meld, startop, startvn)?;
            last_raw = Some(raw);
            addresstable.push(Self::destination(&spc, mask, raw));
            if let Some(lc) = loadcounts.as_mut() {
                let count = emul
                    .loadpoints_len()
                    .ok_or_else(|| KunaError::lowlevel("buildAddresses: loadcounts without loadpoints"))?;
                lc.push(count as int4);
            }
            notdone = jr.next()?;
        }
        // Hand back any collected LOAD records.
        if let Some(lp) = loadpoints.as_mut() {
            if let Some(collected) = emul.take_loadpoints() {
                lp.extend(collected);
            }
        }
        Ok(last_raw.filter(|_| addresstable.len() == 1))
    }

    /// Recover the unnormalized switch variable (C++
    /// `JumpBasic::findUnnormalized`, `jumptable.cc:1616`).
    fn find_unnormalized_basic(
        &mut self,
        fd: &mut Funcdata,
        maxaddsub: uint4,
        _maxleftright: uint4,
        maxext: uint4,
    ) {
        let mut i = self.varnode_index;
        self.normalvn = Some(self.path_meld.get_varnode(i));
        i += 1;
        self.switchvn = self.normalvn;
        self.mark_model(fd, true);

        let mut countaddsub = 0;
        let mut countext = 0;
        let mut normop: Option<OpId> = None;
        while i < self.path_meld.num_common_varnode() {
            let switchvn = self.switchvn.unwrap();
            if !self.flows_only_to_model(fd, switchvn, normop) {
                break;
            }
            let testvn = self.path_meld.get_varnode(i);
            if !fd.vbank().get(switchvn).unwrap().is_written() {
                break;
            }
            let nop = fd.vbank().get(switchvn).unwrap().get_def().unwrap();
            normop = Some(nop);
            let ninput = fd.obank().get(nop).unwrap().num_input();
            let mut j = 0;
            while j < ninput {
                if fd.obank().get(nop).unwrap().get_in(j) == Some(testvn) {
                    break;
                }
                j += 1;
            }
            if j == ninput {
                break;
            }
            match fd.obank().get(nop).unwrap().code() {
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    countaddsub += 1;
                    if countaddsub > maxaddsub {
                        break;
                    }
                    let otherin = fd.obank().get(nop).unwrap().get_in(1 - j).unwrap();
                    if !fd.vbank().get(otherin).unwrap().is_constant() {
                        break;
                    }
                    self.switchvn = Some(testvn);
                }
                OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
                    countext += 1;
                    if countext > maxext {
                        break;
                    }
                    self.switchvn = Some(testvn);
                }
                _ => {}
            }
            if self.switchvn != Some(testvn) {
                break;
            }
            i += 1;
        }
        self.mark_model(fd, false);
    }

    /// Build the case labels via reverse emulation (C++
    /// `JumpBasic::buildLabels`, `jumptable.cc:1660`).
    ///
    /// For each value in the original index range, [`backup2_switch`](Self::backup2_switch)
    /// reverse-emulates the normalization chain (`normalvn` → `switchvn`) to
    /// recover the original switch-statement label.  A non-reversible value (the
    /// default/exit path) labels `NO_LABEL`.
    fn build_labels_basic(
        &self,
        fd: &mut Funcdata,
        addresstable: &mut [Address],
        label: &mut Vec<uintb>,
        orig: &JumpBasicModel,
    ) -> KunaResult<()> {
        let mut origrange = orig.jrange().clone_box();
        let mut notdone = origrange.initialize_for_reading();
        while notdone {
            let val = origrange.get_value();
            let switchval = if origrange.is_reversible() {
                // Reverse-emulate the normalization to get the original switch
                // value.  A failed reversal labels NO_LABEL (the default/exit
                // path or an un-invertible op; C++ warns + NO_LABEL).
                match self.backup2_switch(fd, val) {
                    Ok(v) => v,
                    Err(_) => NO_LABEL,
                }
            } else {
                NO_LABEL // If can't reverse, hopefully default/exit
            };
            label.push(switchval);
            // The address table may have been truncated by the sanity check.
            if label.len() >= addresstable.len() {
                break;
            }
            notdone = origrange.next()?;
        }
        while label.len() < addresstable.len() {
            label.push(NO_LABEL);
        }
        Ok(())
    }

    /// Reverse-emulate the switch normalization to recover the original switch
    /// value from a normalized index value (C++ `JumpBasic::backup2Switch`,
    /// `jumptable.cc:1639`).
    ///
    /// Walks from `normalvn` back to `switchvn`, inverting each normalization op
    /// via the architecture's [`OpBehavior`](kuna_num::opbehavior::OpBehavior)
    /// `recover_input_unary`/`recover_input_binary`.  The normalization is
    /// add/sub/zext/sext/... over a constant, so `recoverInput*` is exact.
    fn backup2_switch(&self, fd: &Funcdata, output_in: uintb) -> KunaResult<uintb> {
        let invn = self
            .switchvn
            .ok_or_else(|| KunaError::lowlevel("backup2Switch: no switchvn"))?;
        let normalvn = self
            .normalvn
            .ok_or_else(|| KunaError::lowlevel("backup2Switch: no normalvn"))?;
        Self::backup_value(fd, normalvn, invn, output_in)
    }

    /// The value `invn` holds when `normalvn`, which a chain of normalization
    /// ops computes from it, holds `output_in` ([`Self::backup2_switch`]).
    fn backup_value(
        fd: &Funcdata,
        normalvn: VarnodeId,
        invn: VarnodeId,
        output_in: uintb,
    ) -> KunaResult<uintb> {
        let mut curvn = normalvn;
        let mut output = output_in;
        while curvn != invn {
            let op = fd
                .vbank()
                .get(curvn)
                .and_then(|v| v.get_def())
                .ok_or_else(|| KunaError::lowlevel("backup2Switch: normalvn not written"))?;
            let opc = fd.obank().get(op).unwrap().code();
            let numin = fd.obank().get(op).unwrap().num_input();
            // Find first non-constant input slot.
            let mut slot = 0;
            while slot < numin {
                let invn_s = fd.obank().get(op).unwrap().get_in(slot).unwrap();
                if !fd.vbank().get(invn_s).unwrap().is_constant() {
                    break;
                }
                slot += 1;
            }
            let behave = fd
                .get_arch()
                .op_behavior(opc)
                .ok_or_else(|| KunaError::lowlevel("backup2Switch: no op behavior"))?;
            let eval = fd.obank().get(op).unwrap().get_eval_type();
            use crate::op::pcodeop_flags as pf;
            if eval & pf::binary != 0 {
                let otherslot = 1 - slot;
                let othervn = fd.obank().get(op).unwrap().get_in(otherslot).unwrap();
                let otheraddr = fd.vbank().get(othervn).unwrap().get_addr().clone();
                let othersize = fd.vbank().get(othervn).unwrap().get_size();
                let otherval = if otheraddr.is_constant() {
                    otheraddr.get_offset()
                } else {
                    // C++ reads a MemoryImage(addr.getSpace(),4,1024,loader); the
                    // other operand is a read-only/global constant load.
                    fd.get_arch().get_load_image_value(&otheraddr, othersize)?
                };
                let sizeout = fd
                    .obank()
                    .get(op)
                    .unwrap()
                    .get_out()
                    .map(|o| fd.vbank().get(o).unwrap().get_size())
                    .unwrap_or(0);
                let slotvn = fd.obank().get(op).unwrap().get_in(slot).unwrap();
                let sizein = fd.vbank().get(slotvn).unwrap().get_size();
                output = behave.recover_input_binary(slot, sizeout, output, sizein, otherval)?;
                curvn = slotvn;
            } else if eval & pf::unary != 0 {
                let sizeout = fd
                    .obank()
                    .get(op)
                    .unwrap()
                    .get_out()
                    .map(|o| fd.vbank().get(o).unwrap().get_size())
                    .unwrap_or(0);
                let slotvn = fd.obank().get(op).unwrap().get_in(slot).unwrap();
                let sizein = fd.vbank().get(slotvn).unwrap().get_size();
                output = behave.recover_input_unary(sizeout, output, sizein)?;
                curvn = slotvn;
            } else {
                return Err(KunaError::lowlevel("Bad switch normalization op"));
            }
        }
        Ok(output)
    }
}

impl Default for JumpBasicModel {
    fn default() -> Self {
        Self::new()
    }
}

impl JumpModel for JumpBasicModel {
    fn is_override(&self) -> bool {
        false
    }

    fn get_table_size(&self) -> int4 {
        self.jrange().get_size() as int4
    }

    fn recover_model(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) -> KunaResult<bool> {
        if self.is_model2 {
            self.recover_model2(fd, indop, matchsize, maxtablesize)
        } else {
            self.recover_model_basic(fd, indop, matchsize, maxtablesize)
        }
    }

    fn build_addresses(
        &self,
        fd: &Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        loadpoints: Option<&mut Vec<LoadTable>>,
        loadcounts: Option<&mut Vec<int4>>,
    ) -> KunaResult<()> {
        let selector = self.build_addresses_basic(fd, indop, addresstable, loadpoints, loadcounts)?;
        self.singleton_selector.set(selector);
        Ok(())
    }

    fn find_unnormalized(
        &mut self,
        fd: &mut Funcdata,
        maxaddsub: uint4,
        maxleftright: uint4,
        maxext: uint4,
    ) -> KunaResult<()> {
        if self.is_model2 {
            self.find_unnormalized2(fd, maxaddsub, maxleftright, maxext)
        } else {
            self.find_unnormalized_basic(fd, maxaddsub, maxleftright, maxext);
            Ok(())
        }
    }

    fn build_labels(
        &self,
        fd: &mut Funcdata,
        addresstable: &mut [Address],
        label: &mut Vec<uintb>,
        orig: &dyn JumpModel,
    ) -> KunaResult<()> {
        // orig is always a JumpBasicModel (the C++ casts to const JumpBasic*).
        let orig = orig
            .as_any()
            .downcast_ref::<JumpBasicModel>()
            .ok_or_else(|| KunaError::lowlevel("buildLabels: orig is not a JumpBasic model"))?;
        self.build_labels_basic(fd, addresstable, label, orig)
    }

    fn fold_in_normalization(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
    ) -> KunaResult<Option<VarnodeId>> {
        // Set the BRANCHIND input to the unnormalized switch variable, so the
        // intervening address calculation becomes dead.
        let switchvn = self
            .switchvn
            .ok_or_else(|| KunaError::lowlevel("foldInNormalization: switchvn not recovered"))?;
        fd.op_set_input(indop, switchvn, 0)?;
        Ok(Some(switchvn))
    }

    fn fold_in_guards(&mut self, fd: &mut Funcdata, jump: &mut JumpTable) -> KunaResult<bool> {
        // C++ JumpBasic::foldInGuards (jumptable.cc:1709).
        //
        // The `pos == nout` arm of foldInOneGuard converts the guard CBRANCH into
        // an unconditional BRANCH via pushBranch (no residue).  The `pos != nout`
        // arm sets the guard CBRANCH predicate to a constant (an `if (1)`/`if (0)`
        // residue); C++ collapses that with a SUBSEQUENT pass — ActionSwitchNorm
        // (coreaction.cc:4793) returns a positive count when a guard folds AND does
        // `getStructure().clear()`, which re-runs `actfullloop` (rule_repeatapply),
        // so `ActionDeterminedBranch` (coreaction.cc:3688, in actmainloop) then
        // severs the now-constant CBRANCH's dead edge.  The Rust port re-runs the
        // loop identically; the only missing piece was that `removeBranch` was a
        // hook in `ActionDeterminedBranch::apply` — now wired (coreaction_early.rs),
        // so the `if (1)` collapses on the re-run exactly as upstream.
        let mut change = false;
        // The base of the table, which stays behind in a register. A position independent image can have it low.
        let bases: Vec<uintb> = (0..self.path_meld.num_ops()).filter_map(|i| self.path_meld.get_op(i)).filter_map(|op| fd.obank().get(op)).flat_map(|op| {
            let least = if op.code() == OpCode::CPUI_INT_ADD { 0xfff } else { 0xffff };
            (0..op.num_input()).filter_map(|slot| op.get_in(slot)).filter_map(|vn| fd.vbank().get(vn)).filter(|vn| vn.is_constant()).map(|vn| vn.get_offset()).filter(|&base| base > least).collect::<Vec<_>>()
        }).collect();
        let nguards = self.selectguards.len();
        for i in 0..nguards {
            let cbranch = match self.selectguards[i].get_branch() {
                Some(c) => c,
                None => continue, // Already normalized
            };
            let is_dead = fd.obank().get(cbranch).map(|o| o.is_dead()).unwrap_or(true);
            if is_dead {
                self.selectguards[i].clear();
                continue;
            }
            // foldInOneGuard mutates the guard record in place (`fold_in_one_guard`
            // is an associated fn — it borrows the single guard, `fd`, and `jump`,
            // all disjoint from the rest of `self`).
            if self.is_model2 {
                jump.set_last_as_default();
                self.selectguards[i].clear();
                change = true;
            } else if Self::fold_in_one_guard(fd, &mut self.selectguards[i], jump, &bases)? {
                change = true;
            }
        }
        Ok(change)
    }

    fn sanity_check(
        &mut self,
        fd: &mut Funcdata,
        indop: OpId,
        addresstable: &mut Vec<Address>,
        loadpoints: &mut Vec<LoadTable>,
        loadcounts: Option<&Vec<int4>>,
    ) -> KunaResult<bool> {
        // C++ JumpBasic::sanityCheck (jumptable.cc:1726).
        if addresstable.is_empty() {
            return Ok(true);
        }
        let unguarded = self.unguarded(fd);
        let rows = if unguarded { Self::code_rows(fd, addresstable) } else { addresstable.as_slice() };
        let mut i = Self::reasonable_rows(fd, rows);
        if i == 0 {
            return Ok(false);
        }
        self.run_on = false;
        if unguarded {
            if let Some(kept) = self.own_values(fd, addresstable) {
                self.keep_values(kept);
                return Ok(true);
            }
            if let Some(own) = Self::own_rows(fd, &addresstable[..i]) {
                i = own;
                self.run_on = true;
            } else {
                let next_table = match self.kuna_next_table_rows(fd, &addresstable[..i]) {
                    NextTableRows::Keep => self.kuna_rows_before_split_instruction(fd, &addresstable[..i]),
                    decided => decided,
                };
                match next_table {
                    NextTableRows::Cut(rows) => {
                        i = rows;
                        self.run_on = true;
                    }
                    NextTableRows::Ask => return Ok(false),
                    NextTableRows::Keep => {}
                }
            }
        }
        if i != addresstable.len() {
            addresstable.truncate(i);
            self.jrange_range_mut().truncate(i as int4);
            if let Some(lc) = loadcounts {
                if i >= 1 && (i - 1) < lc.len() {
                    loadpoints.truncate(lc[i - 1] as usize);
                }
            }
        }
        if crate::kuna_segmentize::table_leaves_image(fd, indop, addresstable) {
            return Ok(false);
        }
        Ok(true)
    }

    fn clone_box(&self) -> Box<dyn JumpModel> {
        // C++ JumpBasic::clone only clones the JumpValues iterator.
        let mut res = JumpBasicModel::new();
        res.is_model2 = self.is_model2;
        res.singleton_selector.set(self.singleton_selector.get());
        if let Some(jr) = &self.jrange {
            res.jrange = Some(jr.clone_box());
        }
        Box::new(res)
    }

    fn clear(&mut self) {
        self.singleton_selector.set(None);
        self.label_rows = None;
        self.rows_rejected = false;
        self.run_on = false;
        self.rebuild = false;
        self.jrange = None;
        self.path_meld.clear();
        self.selectguards.clear();
        self.normalvn = None;
        self.switchvn = None;
        self.extravn = None;
        self.orig_path_meld.clear();
        self.loop_carried_seeds.clear();
    }

    fn take_rebuild(&mut self) -> bool {
        std::mem::take(&mut self.rebuild)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl JumpBasicModel {
    /// The number of leading rows of a non-empty `addresstable` the sanity
    /// check keeps: none when the first is zero, else up to the first row that
    /// is zero, or far from the first with no memory behind it.
    fn reasonable_rows(fd: &Funcdata, addresstable: &[Address]) -> usize {
        let addr0 = addresstable[0].get_offset();
        if addr0 == 0 {
            return 0;
        }
        let mut i = 1;
        while i < addresstable.len() {
            let oi = addresstable[i].get_offset();
            if oi == 0 {
                break;
            }
            let diff = if addr0 < oi { oi.wsub(addr0) } else { addr0.wsub(oi) };
            if diff > 0xffff && !fd.get_arch().is_mapped_target(&addresstable[i]) {
                break;
            }
            i += 1;
        }
        i
    }

    /// (kuna) The leading rows that may be code. A row is none where the segment
    /// that holds it is not executable. So a table of labels ends at the dynamic
    /// section behind it, whose tags and sizes are small numbers. Where the first
    /// row is no code either, the segments say nothing about this table, and every
    /// row stays. Only for a table that no guard bounds: a row that the code's own
    /// check lets through is an entry, and code can lie in a segment that is made
    /// executable at run time.
    fn code_rows<'a>(fd: &Funcdata, rows: &'a [Address]) -> &'a [Address] {
        let loader = fd.get_arch().loader.as_ref().and_then(|loader| loader.try_borrow().ok());
        let Some(loader) = loader else { return rows };
        let is_no_code = |row: &Address| {
            loader.backing_segment_flags(row.get_offset()).is_some_and(|flags| flags & section_flags::CODE == 0)
        };
        let end = rows.iter().position(is_no_code).filter(|&end| end > 0);
        &rows[..end.unwrap_or(rows.len())]
    }

    /// (kuna `switchrunon`) Whether no guard bounds the table: the model
    /// recorded none, or (`switchrunonguard`) the variable the table was
    /// sized from can still take the largest value its width allows, so the
    /// guards it recorded test other values or only take out a few.
    fn unguarded(&self, fd: &Funcdata) -> bool {
        if self.selectguards.is_empty() {
            return true;
        }
        if self.is_model2 || self.varnode_index >= self.path_meld.num_common_varnode() {
            return false;
        }
        let vn = self.path_meld.get_varnode(self.varnode_index);
        let top = Self::width_range(fd, vn).0.get_max();
        self.jrange().contains(top).unwrap_or(false)
    }

    /// (kuna `switchrunonguard`) The values to keep when a guard took out a
    /// value below the range's first one, so the range wraps past its top
    /// and the rows of the values under it come last: read in value order,
    /// the function's own rows, then rows that run on into other functions
    /// ([`Self::own_rows`]). `None` when the range does not wrap or nothing
    /// is cut.
    fn own_values(&self, fd: &Funcdata, rows: &[Address]) -> Option<Vec<uintb>> {
        if self.is_model2 {
            return None;
        }
        let mut range = self.jrange().clone_box();
        let mut values = Vec::with_capacity(rows.len());
        let mut more = range.initialize_for_reading();
        while more && values.len() <= rows.len() {
            values.push(range.get_value());
            more = range.next().unwrap_or(false);
        }
        if values.len() != rows.len() {
            return None;
        }
        let wrap = values.iter().position(|&value| value < values[0])?;
        let ordered: Vec<Address> = rows[wrap..].iter().chain(&rows[..wrap]).cloned().collect();
        let reasonable = Self::reasonable_rows(fd, Self::code_rows(fd, &ordered));
        let own = Self::own_rows(fd, &ordered[..reasonable])?;
        Some(values[wrap..].iter().chain(&values[..wrap]).take(own).copied().collect())
    }

    /// Retain the selector and its path, but enumerate only these indices.
    fn set_exact_domain(&mut self, kept: Vec<uintb>) {
        let (vn, op) = (self.jrange().get_start_varnode(), self.jrange().get_start_op());
        let mut exact = JumpValuesRange::new();
        exact.set_values(kept);
        if let Some(vn) = vn {
            exact.set_start_vn(vn);
        }
        if let Some(op) = op {
            exact.set_start_op(op);
        }
        self.jrange = Some(Box::new(exact));
    }

    /// (kuna `switchrunonguard`) The cut comes after address recovery.
    fn keep_values(&mut self, kept: Vec<uintb>) {
        self.set_exact_domain(kept);
        self.rebuild = true;
    }

    /// (kuna `switchextent`) Where an unguarded table whose rows leave the
    /// function and that the run-on cut keeps whole ends: at the lowest jump
    /// table above it, of this function or of the next ones
    /// (`kuna_switchextent::later_tables`). A jump-table partial asks the flow
    /// for the next functions' tables first ([`NextTableRows::Ask`]).
    fn kuna_next_table_rows(&self, fd: &Funcdata, rows: &[Address]) -> NextTableRows {
        if !fd.get_arch().switch_extent || self.is_model2 {
            return NextTableRows::Keep;
        }
        let entry = fd.get_address();
        let Some(owner) = fd.get_arch().function_owner(entry) else { return NextTableRows::Keep };
        if rows.iter().all(|row| owner(row.get_offset()) == Some(entry.get_offset())) {
            return NextTableRows::Keep;
        }
        let Some((table, stride, _)) = self.kuna_table_read(fd) else { return NextTableRows::Keep };
        let Some(later) = fd.kuna_later_tables.as_ref() else {
            if fd.is_jumptable_recovery_on() {
                fd.kuna_later_wanted.set(Some(table));
                return NextTableRows::Ask;
            }
            return NextTableRows::Keep;
        };
        let own = fd.kuna_extent_tables.as_deref().map_or(&[][..], |t| t.tables.as_slice());
        let space = entry.get_space().cloned();
        let next = own
            .iter()
            .chain(later.iter())
            .copied()
            .filter(|&t| t > table)
            .filter(|&t| {
                space.as_ref().is_some_and(|s| {
                    let (a, b) = (Address::new(Rc::clone(s), table), Address::new(Rc::clone(s), t));
                    fd.get_arch().in_section_of(&a, &b)
                })
            })
            .min();
        match next.map(|next| ((next - table) / stride) as usize) {
            Some(n) if n >= 2 && n < rows.len() => NextTableRows::Cut(n),
            _ => NextTableRows::Keep,
        }
    }

    fn kuna_table_read(&self, fd: &Funcdata) -> Option<(u64, u64, VarnodeId)> {
        let nearest_load = (0..self.path_meld.num_ops())
            .filter_map(|i| self.path_meld.get_op(i))
            .find(|&op| fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_LOAD))?;
        let (table, stride, index) = crate::kuna_switchextent::table_read(fd, nearest_load)?;
        let width = fd.obank().get(nearest_load)?.get_out().and_then(|vn| fd.vbank().get(vn)).map(|v| v.get_size());
        (width == Some(stride as int4)).then_some((table, stride, index))
    }

    fn kuna_rows_before_split_instruction(&self, fd: &Funcdata, rows: &[Address]) -> NextTableRows {
        if !fd.get_arch().switch_extent || self.is_model2 || !self.kuna_selector_spans_a_byte(fd) {
            return NextTableRows::Keep;
        }
        let Some((table, stride, _)) = self.kuna_table_read(fd) else { return NextTableRows::Keep };
        let Some(extent) = fd.kuna_extent_tables.as_deref() else {
            if fd.is_jumptable_recovery_on() {
                fd.kuna_later_wanted.set(Some(table));
                return NextTableRows::Ask;
            }
            return NextTableRows::Keep;
        };
        let offsets: Vec<u64> = rows.iter().map(|row| row.get_offset()).collect();
        Self::kuna_speculation(fd, extent, table, stride)
            .and_then(|speculation| speculation.rows_before_split_instruction(&offsets))
            .map_or(NextTableRows::Keep, NextTableRows::Cut)
    }

    /// (kuna `switchrunon`) How many leading rows of an unguarded table belong
    /// to the function, when the rest run on into other functions.
    fn own_rows(fd: &Funcdata, rows: &[Address]) -> Option<usize> {
        let entry = fd.get_address();
        let owner = fd.get_arch().function_owner(entry)?;
        let space = entry.get_space()?.get_index();
        if rows.iter().any(|row| row.get_space().is_none_or(|s| s.get_index() != space)) {
            return None;
        }
        let offsets: Vec<uintb> = rows.iter().map(|row| row.get_offset()).collect();
        let cut = crate::kuna_switchrunon::own_rows(entry.get_offset(), &offsets, owner)?;
        fd.get_arch().in_section_of(entry, &rows[cut]).then_some(cut)
    }

    /// (kuna) Does a merge in `target` take one value from `guard` and another from `switchbl`? The folded
    /// guard has no edge of its own, and the value it brings would be lost.
    fn merges_apart(fd: &Funcdata, target: BlockId, guard: BlockId, switchbl: BlockId, bases: &[uintb]) -> bool {
        let source = |mut vn: VarnodeId| {
            while let Some(copy) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|def| fd.obank().get(def)).filter(|def| def.code() == OpCode::CPUI_COPY) {
                let Some(from) = copy.get_in(0) else { break };
                vn = from;
            }
            vn
        };
        let same = |a: VarnodeId, b: VarnodeId| {
            let (a, b) = (source(a), source(b));
            if fd.vbank().get(b).is_some_and(|b| b.is_constant() && bases.contains(&b.get_offset())) {
                return true;
            }
            a == b || matches!((fd.vbank().get(a), fd.vbank().get(b)), (Some(x), Some(y)) if x.is_constant() && y.is_constant() && x.get_offset() == y.get_offset())
        };
        let block = fd.bblocks_ref().block(target);
        let edges = |from: BlockId| (0..block.size_in()).filter(|&i| block.get_in(i) == from).collect::<Vec<_>>();
        let (guards, switches) = (edges(guard), edges(switchbl));
        fd.bb_ops(target).into_iter().filter_map(|op| fd.obank().get(op)).filter(|op| op.code() == OpCode::CPUI_MULTIEQUAL).any(|merge| {
            let read = merge.get_out().and_then(|out| fd.vbank().get(out)).is_some_and(|out| out.get_consume() != 0 && !out.has_no_descend());
            read && guards.iter().any(|&g| switches.iter().any(|&s| {
                matches!((merge.get_in(g as int4), merge.get_in(s as int4)), (Some(a), Some(b)) if !same(a, b))
            }))
        })
    }

    /// Fold a single guard CBRANCH into the switch's default destination (C++
    /// `JumpBasic::foldInOneGuard`, `jumptable.cc`).
    ///
    /// If the guard branch goes directly into the switch block, route its other
    /// (out-of-range) target through the switch as the folded default — either by
    /// adding it as a new no-label destination (and converting the CBRANCH to an
    /// unconditional BRANCH into the switch via `pushBranch`) or, when the target
    /// is already a switch destination, by making the CBRANCH unconditional toward
    /// the switch and recording that destination as the default block.
    ///
    /// Reached from `fold_in_guards` (the constant-predicate `if (1)` residue the
    /// `pos != nout` arm leaves is collapsed in place here, see that arm).
    fn fold_in_one_guard(
        fd: &mut Funcdata,
        guard: &mut GuardRecord,
        jump: &mut JumpTable,
        bases: &[uintb],
    ) -> KunaResult<bool> {
        let cbranch = match guard.get_branch() {
            Some(c) => c,
            None => return Ok(false),
        };
        let cbranchblock = match fd.obank().get(cbranch).and_then(|o| o.get_parent()) {
            Some(b) => b,
            None => return Ok(false),
        };
        // The guard branch may have been converted between recovery and now.
        if fd.bblocks_ref().block(cbranchblock).size_out() != 2 {
            return Ok(false);
        }
        let mut indpath = guard.get_path();
        if fd.bblocks_ref().block(cbranchblock).get_flip_path() {
            indpath = 1 - indpath;
        }
        let switchbl = match jump.get_indirect_op().and_then(|io| fd.obank().get(io)).and_then(|o| o.get_parent()) {
            Some(b) => b,
            None => return Ok(false),
        };
        // Guard must go directly into the switch block.
        if fd.bblocks_ref().block(cbranchblock).get_out(indpath) != switchbl {
            return Ok(false);
        }
        let guardtarget = fd.bblocks_ref().block(cbranchblock).get_out(1 - indpath);

        let nout = fd.bblocks_ref().block(switchbl).size_out();
        let mut pos = 0;
        while pos < nout {
            if fd.bblocks_ref().block(switchbl).get_out(pos) == guardtarget {
                break;
            }
            pos += 1;
        }
        // There can be only one folded target.
        if (jump.has_folded_default() || jump.default_pinned) && jump.get_default_block() != pos {
            return Ok(false);
        }
        if !fd.block_no_intervening_statement(switchbl) {
            return Ok(false);
        }
        if pos == nout {
            // Add the new destination to the table without a label and treat it as
            // the default/exit case; route the guard branch into the switch.
            jump.add_block_to_switch(fd, guardtarget, NO_LABEL)?;
            jump.set_last_as_default();
            fd.push_branch(cbranchblock, 1 - indpath, switchbl)?;
        } else {
            if Self::merges_apart(fd, guardtarget, cbranchblock, switchbl, bases) {
                return Ok(false);
            }
            // The guard's out-of-range target is already a switch destination:
            // make the CBRANCH unconditional toward the switch (set the predicate
            // constant) and record that block as the default.
            let is_flip = fd.obank().get(cbranch).map(|o| o.is_boolean_flip()).unwrap_or(false);
            let val: uintb = if (indpath == 0) != is_flip { 0 } else { 1 };
            let in0_size = fd
                .obank()
                .get(cbranch)
                .and_then(|o| o.get_in(0))
                .and_then(|v| fd.vbank().get(v))
                .map(|v| v.get_size())
                .unwrap_or(1);
            let c = fd.new_constant(in0_size, val);
            fd.op_set_input(cbranch, c, 1)?;
            jump.set_default_block(pos);
        }
        jump.set_folded_default();
        guard.clear();
        Ok(true)
    }

    /// Construct an empty model-2 (C++ `JumpBasic2(JumpTable*)`).
    pub fn new_model2() -> JumpBasicModel {
        let mut m = JumpBasicModel::new();
        m.is_model2 = true;
        m
    }

    /// Pass in the prior PathMeld calculation (C++ `JumpBasic2::initializeStart`,
    /// `jumptable.cc:1805`).
    pub fn initialize_start(&mut self, pmeld: &PathMeld) {
        if pmeld.empty() {
            self.extravn = None;
            return;
        }
        self.extravn = Some(pmeld.get_varnode(pmeld.num_common_varnode() - 1));
        self.orig_path_meld.set_from(pmeld);
    }

    /// Recover the model-2 (default-path) switch (C++ `JumpBasic2::recoverModel`,
    /// `jumptable.cc:1817`).
    fn recover_model2(
        &mut self,
        fd: &mut Funcdata,
        _indop: OpId,
        matchsize: uint4,
        maxtablesize: uint4,
    ) -> KunaResult<bool> {
        let joinvn = match self.extravn {
            None => return Ok(false),
            Some(v) => v,
        };
        if !fd.vbank().get(joinvn).unwrap().is_written() {
            return Ok(false);
        }
        let multiop = fd.vbank().get(joinvn).unwrap().get_def().unwrap();
        if fd.obank().get(multiop).unwrap().code() != OpCode::CPUI_MULTIEQUAL {
            return Ok(false);
        }
        if fd.obank().get(multiop).unwrap().num_input() != 2 {
            return Ok(false);
        }
        // Search for a constant along one of the paths.
        let mut extravalue = 0;
        let mut path = 2;
        for p in 0..2 {
            let vn = fd.obank().get(multiop).unwrap().get_in(p).unwrap();
            if !fd.vbank().get(vn).unwrap().is_written() {
                continue;
            }
            let copyop = fd.vbank().get(vn).unwrap().get_def().unwrap();
            if fd.obank().get(copyop).unwrap().code() != OpCode::CPUI_COPY {
                continue;
            }
            let othervn = fd.obank().get(copyop).unwrap().get_in(0).unwrap();
            if fd.vbank().get(othervn).unwrap().is_constant() {
                extravalue = fd.vbank().get(othervn).unwrap().get_offset();
                path = p;
                break;
            }
        }
        if path == 2 {
            return Ok(false);
        }
        let mparent = fd.obank().get(multiop).unwrap().get_parent().unwrap();
        let rootbl = fd.bblocks_ref().block(mparent).get_in(1 - path);
        let pathout = fd.bblocks_ref().block(mparent).get_in_rev_index(1 - path);

        let mut jdef = JumpValuesRangeDefault::new();
        jdef.set_extra_value(extravalue);
        jdef.set_default_vn(joinvn);
        let defop = self
            .orig_path_meld
            .get_op(self.orig_path_meld.num_ops() - 1)
            .ok_or_else(|| KunaError::lowlevel("JumpBasic2: orig path empty"))?;
        jdef.set_default_op(defop);
        self.jrange = Some(Box::new(jdef));

        JumpBasic::find_determining_varnodes(fd, &mut self.path_meld, multiop, 1 - path)?;
        self.find_normalized(fd, rootbl, pathout, matchsize, maxtablesize, _indop)?;
        if self.jrange().get_size() > maxtablesize as uintb {
            return Ok(false);
        }
        // Insert the final sequence after the MULTIEQUAL.
        let orig = self.orig_path_meld.clone();
        self.path_meld.append(&orig);
        self.varnode_index += self.orig_path_meld.num_common_varnode();
        Ok(true)
    }

    /// Model-2 unnormalized switch recovery (C++ `JumpBasic2::findUnnormalized`,
    /// `jumptable.cc:1887`).
    fn find_unnormalized2(
        &mut self,
        fd: &mut Funcdata,
        maxaddsub: uint4,
        maxleftright: uint4,
        maxext: uint4,
    ) -> KunaResult<()> {
        self.normalvn = Some(self.path_meld.get_varnode(self.varnode_index));
        if self.check_normal_dominance(fd) {
            self.find_unnormalized_basic(fd, maxaddsub, maxleftright, maxext);
            return Ok(());
        }
        // Go backward from the unnormalized variable to the normalized variable.
        let extravn = self.extravn.unwrap();
        self.switchvn = Some(extravn);
        let multiop = fd.vbank().get(extravn).unwrap().get_def().unwrap();
        let in0 = fd.obank().get(multiop).unwrap().get_in(0);
        let in1 = fd.obank().get(multiop).unwrap().get_in(1);
        if in0 == self.normalvn || in1 == self.normalvn {
            self.normalvn = self.switchvn;
            Ok(())
        } else {
            Err(KunaError::lowlevel("Backward normalization not implemented"))
        }
    }

    /// Check if the block defining the normalized var dominates the switch (C++
    /// `JumpBasic2::checkNormalDominance`, `jumptable.cc:1872`).
    fn check_normal_dominance(&self, fd: &Funcdata) -> bool {
        let normalvn = self.normalvn.unwrap();
        if fd.vbank().get(normalvn).unwrap().is_input() {
            return true;
        }
        let defblock = fd
            .obank()
            .get(fd.vbank().get(normalvn).unwrap().get_def().unwrap())
            .unwrap()
            .get_parent();
        let defblock = match defblock {
            None => return false,
            Some(b) => b,
        };
        let mut switchblock = self.path_meld.get_op(0).and_then(|o| fd.obank().get(o).unwrap().get_parent());
        while let Some(sb) = switchblock {
            if sb == defblock {
                return true;
            }
            switchblock = fd.bblocks_ref().block(sb).get_immed_dom();
        }
        false
    }
}

// ---------------------------------------------------------------------------
// JumpTable (jumptable.hh:542, jumptable.cc:2379-3016)
// ---------------------------------------------------------------------------

/// Recovery status for a specific JumpTable (C++ `JumpTable::RecoveryMode`,
/// `jumptable.hh:545`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    /// JumpTable is fully recovered.
    Success,
    /// Normal failure to recover.
    FailNormal,
    /// Likely \b thunk.
    FailThunk,
    /// Likely \b return operation.
    FailReturn,
    /// Address formed by CALLOTHER.
    FailCallother,
}

/// An address table index and its corresponding out-edge (C++
/// `JumpTable::IndexPair`, `jumptable.hh:557`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexPair {
    /// Out-edge index for the basic-block (C++ `IndexPair::blockPosition`).
    pub block_position: int4,
    /// Index of address targeting the basic-block (C++ `IndexPair::addressIndex`).
    pub address_index: int4,
}

impl IndexPair {
    /// Construct a pair (C++ `IndexPair(int4 pos,int4 index)`).
    pub fn new(block_position: int4, address_index: int4) -> IndexPair {
        IndexPair { block_position, address_index }
    }
}

impl PartialOrd for IndexPair {
    fn partial_cmp(&self, op2: &IndexPair) -> Option<std::cmp::Ordering> {
        Some(self.cmp(op2))
    }
}

impl Ord for IndexPair {
    /// Compare by position then by index (C++ `IndexPair::operator<`,
    /// `jumptable.hh:634`).
    fn cmp(&self, op2: &IndexPair) -> std::cmp::Ordering {
        if self.block_position != op2.block_position {
            return self.block_position.cmp(&op2.block_position);
        }
        self.address_index.cmp(&op2.address_index)
    }
}

/// A map from values to control-flow targets within a function (C++ `JumpTable`,
/// `jumptable.hh:542`).
///
/// Attached to a specific `CPUI_BRANCHIND`; encapsulates the information needed
/// to model the indirect jump as a \e switch.
pub struct JumpTable {
    /// Maximum ADDs or SUBs to normalize (C++ `JumpTable::maxaddsub`).
    pub(crate) maxaddsub: uint4,
    /// Maximum shifts to normalize (C++ `JumpTable::maxleftright`).
    pub(crate) maxleftright: uint4,
    /// Maximum extensions to normalize (C++ `JumpTable::maxext`).
    pub(crate) maxext: uint4,
    /// Current model of how the jump table is implemented in code.
    jmodel: Option<Box<dyn JumpModel>>,
    /// Initial jump table model, which may be incomplete (C++ `origmodel`).
    origmodel: Option<Box<dyn JumpModel>>,
    /// Raw addresses in the jump-table (C++ `addresstable`).
    addresstable: Vec<Address>,
    /// Map from basic-blocks to address table index (C++ `block2addr`).
    block2addr: Vec<IndexPair>,
    /// The case label for each explicit target (C++ `label`).
    label: Vec<uintb>,
    /// Any recovered in-memory data for the jump-table (C++ `loadpoints`).
    loadpoints: Vec<LoadTable>,
    /// (kuna) The memory the flow-time model read to reach the rows of
    /// `addresstable`; checked by [`Self::match_model`].
    row_loads: Option<RowLoads>,
    /// Absolute address of the BRANCHIND jump (C++ `opaddress`).
    opaddress: Address,
    /// CPUI_BRANCHIND linked to \b this jump-table (C++ `indirect`).
    indirect: Option<OpId>,
    /// Bits of the switch variable being consumed (C++ `switchVarConsume`).
    switch_var_consume: uintb,
    /// The out-edge corresponding to the \e default switch destination (-1 =
    /// undefined) (C++ `defaultBlock`).
    default_block: int4,
    /// Number of CBRANCH guards the recovered model recorded on the switch
    /// index (kuna; 0 when no range guard bounds the table).
    kuna_guard_count: int4,
    /// Block out-edge corresponding to last entry in the address table.
    last_block: int4,
    /// Number of times recovery attempted on \b this table (C++ `recoverCount`).
    recover_count: int4,
    /// Display format for integer \e case values (C++ `displayFormat`).
    display_format: uint4,
    /// Set to \b true if \b this table is incomplete (C++ `partialTable`).
    partial_table: bool,
    /// (kuna) Staged again because later flow re-entered the code before it.
    reentered: bool,
    target_encoding: Option<(i32, u64)>,
    /// Set to \b true if in-memory model data should be collected
    /// (C++ `collectloads`).
    collectloads: bool,
    /// The \e default block is the target of a folded CBRANCH (cannot have a
    /// label) (C++ `defaultIsFolded`).
    default_is_folded: bool,
    /// (kuna) The case labels are correct only while `default_block` stays the
    /// default, so no guard may be folded into another destination.
    default_pinned: bool,
    /// (kuna) The flow-time table values behind each out-edge, as
    /// `(out-edge, address)`, kept when the model is dropped so that the
    /// trivial labels are values the switch selector computes.
    case_values: Vec<(int4, Address)>,
    /// (kuna) Render case labels as signed integers.  Set by the lowered-switch
    /// install when the recovered switch variable is signed (the C++ derives this
    /// from `getSwitchType()`; a kuna hand-built table records it directly because
    /// the synthesized BRANCHIND input may not carry the recovered signed type).
    kuna_signed_labels: bool,
    /// (kuna) For a synthetic lowered-switch table only: the storage `(addr,size)`
    /// of the recovered switch variable.  `kuna_install_lowered_switch` runs
    /// pre-SSA and points the synthesized BRANCHIND at a free read of this
    /// storage; heritage may then normalize that too-small read up to the
    /// register range's full width, leaving no reaching def at the BRANCHIND's
    /// program point and nulling the input.  `kuna_repair_lowered_switch_inputs`
    /// uses this record (set only on the synthetic table) to re-point the
    /// BRANCHIND at the live SSA value reaching it, so the header renders
    /// `switch(V)`.  `None` on every naturally-recovered table.
    kuna_lowered_var: Option<(Address, int4)>,
    flow_addresses_proven: bool,
}

/// How a stated jump's case labels follow from its branch operand: the operand
/// is the destination itself, or a classic PowerPC CTR/LR value whose two low
/// bits the transfer discards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatedSelector {
    Address,
    PowerPcAligned,
}

#[derive(Debug)]
pub struct StatedJump {
    pub targets: Vec<Address>,
    pub selector: StatedSelector,
}

impl JumpTable {
    /// Construct with the address of the BRANCHIND being modeled
    /// (C++ `JumpTable::JumpTable(Address ad)`, `jumptable.cc:2534`).
    pub fn new(ad: Address) -> JumpTable {
        JumpTable {
            maxaddsub: 1,
            maxleftright: 1,
            maxext: 1,
            jmodel: None,
            origmodel: None,
            addresstable: Vec::new(),
            block2addr: Vec::new(),
            label: Vec::new(),
            loadpoints: Vec::new(),
            row_loads: None,
            opaddress: ad,
            indirect: None,
            switch_var_consume: !0u64,
            default_block: -1,
            kuna_guard_count: 0,
            last_block: -1,
            recover_count: 0,
            display_format: 0,
            partial_table: false,
            reentered: false,
            target_encoding: None,
            collectloads: false,
            default_is_folded: false,
            default_pinned: false,
            case_values: Vec::new(),
            kuna_signed_labels: false,
            kuna_lowered_var: None,
            flow_addresses_proven: false,
        }
    }

    /// Build the flow table directly from the complete stated set. The
    /// BRANCHIND operand remains the selector in its native addressable units.
    pub(crate) fn from_stated_targets(op: OpId, site: Address, fact: &StatedJump) -> Self {
        let units = u64::from(site.get_space().expect("code space").get_word_size());
        let values = fact.targets.iter().map(|a| a.get_offset() / units).collect();
        let mut table = Self::new(site);
        table.indirect = Some(op);
        table.addresstable = fact.targets.clone();
        table.jmodel = Some(Box::new(crate::kuna_constselectjump::JumpModelConstSelect::stated(values, fact.selector)));
        table
    }

    /// Clone from another table (C++ `JumpTable::JumpTable(const JumpTable*)`,
    /// `jumptable.cc:2541`): copy the recovered addresses/loadpoints and the
    /// permanent fields, clone the model's value iterator, but reset the per-
    /// instance state (`indirect`/`origmodel`/`block2addr`/`default_block`).
    pub fn new_clone(op2: &JumpTable) -> JumpTable {
        JumpTable {
            maxaddsub: op2.maxaddsub,
            maxleftright: op2.maxleftright,
            maxext: op2.maxext,
            jmodel: op2.jmodel.as_ref().map(|m| m.clone_box()),
            origmodel: None,
            addresstable: op2.addresstable.clone(),
            block2addr: Vec::new(),
            label: Vec::new(),
            loadpoints: op2.loadpoints.clone(),
            row_loads: op2.row_loads.clone(),
            opaddress: op2.opaddress.clone(),
            indirect: None,
            switch_var_consume: !0u64,
            default_block: -1,
            kuna_guard_count: 0,
            last_block: op2.last_block,
            recover_count: op2.recover_count,
            display_format: op2.display_format,
            partial_table: op2.partial_table,
            reentered: op2.reentered,
            target_encoding: op2.target_encoding,
            collectloads: op2.collectloads,
            default_is_folded: false,
            default_pinned: false,
            case_values: Vec::new(),
            kuna_signed_labels: op2.kuna_signed_labels,
            kuna_lowered_var: op2.kuna_lowered_var.clone(),
            flow_addresses_proven: op2.flow_addresses_proven,
        }
    }

    /// Return \b true if a model has been recovered (C++ `isRecovered`).
    pub fn is_recovered(&self) -> bool {
        !self.addresstable.is_empty()
    }

    /// Return \b true if \e case labels are computed (C++ `isLabelled`).
    pub fn is_labelled(&self) -> bool {
        !self.label.is_empty()
    }

    /// Return \b true if \b this table was manually overridden (C++ `isOverride`,
    /// `jumptable.cc:2597`).
    pub fn is_override(&self) -> bool {
        match &self.jmodel {
            None => false,
            Some(m) => m.is_override(),
        }
    }

    /// Return \b true if \b this is a partial table needing more recovery
    /// (C++ `isPartial`).
    pub fn is_partial(&self) -> bool {
        self.partial_table
    }

    /// Mark whatever is recovered so far as the complete table (C++ `markComplete`).
    pub fn mark_complete(&mut self) {
        self.partial_table = false;
    }

    /// (kuna) Stage this recovered table again: later flow re-entered the
    /// code before it, so its target may now be one of several constants.
    pub(crate) fn kuna_retry_flow(&mut self) {
        self.partial_table = true;
        self.reentered = true;
    }
    /// (kuna) Has flow extended or staged this table again for re-entry? Such a
    /// table is followed many times, so flow follows each destination once.
    pub(crate) fn kuna_is_reentered(&self) -> bool {
        self.reentered
    }
    /// (kuna) The constant-select model needs `constselectjump on`, except on a
    /// table staged again for re-entry, which only `off` prevents.
    pub(crate) fn kuna_admits_const_select(&self, mode: crate::kuna_constselectjump::ConstSelectMode) -> bool {
        mode == crate::kuna_constselectjump::ConstSelectMode::On || self.reentered
    }
    /// (kuna) The synthetic return destination, when the model proved the
    /// dispatch can also jump to the caller's return address.
    pub(crate) fn kuna_return_default(&self) -> Option<&Address> {
        self.jmodel
            .as_ref()
            .filter(|model| model.kuna_returns_to_caller())
            .and_then(|_| self.addresstable.last())
    }
    /// (kuna) Forget the synthetic return destination; the remaining constant
    /// targets keep their model.
    pub(crate) fn kuna_drop_return_default(&mut self) {
        use crate::kuna_constselectjump::JumpModelConstSelect;
        if let Some(model) = self.jmodel.as_ref()
            .and_then(|m| m.as_any().downcast_ref::<JumpModelConstSelect>())
            .filter(|m| m.kuna_returns_to_caller())
        {
            let dests = model.destinations().to_vec();
            self.addresstable.pop();
            self.jmodel = Some(Box::new(JumpModelConstSelect::from_flow_targets(dests, None)));
        }
    }
    /// (kuna) Is this a re-entry retry of a table whose followed targets must
    /// survive a failed second stage?
    pub(crate) fn kuna_keeps_recovered_targets(&self) -> bool {
        self.reentered && self.partial_table && !self.addresstable.is_empty()
    }
    /// Add an exact edge-local target without running another partial decompile.
    pub(crate) fn kuna_extend_flow_target(
        &mut self, selector: uintb, target: Address, align: i32, limit: usize,
    ) -> Option<bool> {
        use crate::kuna_constselectjump::{kuna_destination_is_local, target_offset, JumpModelConstSelect};
        if self.is_override() || !kuna_destination_is_local(self.opaddress.get_offset(), target.get_offset()) {
            return None;
        }
        let model = self.jmodel.as_ref()?;
        let stub = self.kuna_return_default().cloned();
        if stub.as_ref() == Some(&target) { return None; }
        let rows = &self.addresstable[..self.addresstable.len() - usize::from(stub.is_some())];
        let word_size = target.get_space()?.get_word_size();
        let mut dests = if let Some(model) = model.as_any().downcast_ref::<JumpModelConstSelect>() {
            if model.destinations().len() != rows.len() { return None; }
            model.destinations().to_vec()
        } else if let Some(raw) = model.as_any().downcast_ref::<JumpBasicModel>()
            .and_then(|basic| basic.singleton_selector.get())
            .filter(|&raw| matches!(rows, [row] if row.get_offset() == target_offset(raw, word_size, align)))
        {
            vec![raw]
        } else if word_size == 1 && align == 0 && !rows.is_empty() {
            rows.iter().map(Address::get_offset).collect()
        } else {
            return None;
        };
        // Distinct raw operands can dispatch to the same aligned byte address.
        if dests.contains(&selector) { return Some(false); }
        if self.addresstable.len() >= limit { return None; }
        dests.push(selector);
        dests.sort_unstable();
        if stub.is_some() { self.addresstable.pop(); }
        self.addresstable.push(target);
        self.addresstable.sort();
        if let Some(address) = &stub { self.addresstable.push(address.clone()); }
        self.jmodel = Some(Box::new(JumpModelConstSelect::from_flow_targets(
            dests, stub.as_ref().map(Address::get_offset))));
        self.reentered = true;
        self.partial_table = false;
        self.row_loads = None;
        Some(true)
    }

    /// A conditional re-entry may repeat the bounds check. On the finished
    /// flow graph, enumerate the merged selector and require each actual
    /// transfer to read the original table rows and reach a known destination.
    pub(crate) fn kuna_covers_guarded_dispatch(&self, fd: &Funcdata, jump: OpId) -> bool {
        let Some(rows) = self.row_loads.as_ref() else { return false };
        let Some(op) = fd.obank().get(jump) else { return false };
        if op.is_dead() || op.code() != OpCode::CPUI_BRANCHIND { return false; }
        let (Some(block), Some(target)) = (op.get_parent(), op.get_in(0)) else { return false };
        let known: BTreeSet<_> = self.address_table().iter().map(Address::get_offset).collect();
        let cap = fd.get_arch().max_jumptable_size as u64;
        let word_size = self.opaddress.get_space().unwrap().get_word_size();
        for phi in fd.bb_ops(block) {
            let multi = fd.obank().get(phi).unwrap();
            if multi.code() != OpCode::CPUI_MULTIEQUAL { continue; }
            let mut values = BTreeSet::new();
            let covered = (0..multi.num_input()).all(|edge| {
                let Some(range) = JumpBasicModel::guarded_input_range(
                    fd, block, edge, multi.get_in(edge).unwrap(),
                ) else { return false };
                if range.is_empty() || range.get_size() > cap { return false; }
                let mut value = range.get_min();
                loop {
                    values.insert(value);
                    if values.len() as u64 > cap { return false; }
                    if !range.get_next(&mut value) { return true; }
                }
            });
            if !covered || values.is_empty() { continue; }
            let selector = multi.get_out().unwrap();
            if values.into_iter().all(|value| {
                let mut emu = EmulateFunction::new(fd);
                emu.set_load_collect(true);
                emu.seed_varnode_value(selector, value);
                let Some(raw) = emu.evaluate_held(target, 64) else { return false };
                let loads = emu.take_loadpoints().unwrap_or_default();
                loads.split_last().is_some_and(|(last, before)| {
                    RowLoads::covers(&rows.entries, last)
                        && before.iter().all(|load| RowLoads::covers(&rows.reached, load))
                }) && known.contains(&AddrSpace::address_to_byte(raw, word_size))
            }) {
                return true;
            }
        }
        false
    }

    /// Whether the table loads of one path read what recovery read: the last a
    /// recovered row, the earlier ones memory reached on the way to it.
    pub(crate) fn kuna_reads_recovered_rows(&self, fd: &Funcdata, loads: &[(i32, u64, i32)]) -> bool {
        let Some(rows) = self.row_loads.as_ref() else { return false };
        let table = |&(space, at, size): &(i32, u64, i32)| {
            let space = fd.get_arch().manage().get_space(space)?;
            Some(LoadTable::single(Address::new(Rc::clone(space), at), size))
        };
        loads.split_last().is_some_and(|(last, before)| {
            table(last).is_some_and(|row| RowLoads::covers(&rows.entries, &row))
                && before.iter().all(|load| table(load).is_some_and(|l| RowLoads::covers(&rows.reached, &l)))
        })
    }

    /// Whether the recovered destinations came from entries in memory.
    pub(crate) fn kuna_reads_table_entries(&self) -> bool {
        self.row_loads.as_ref().is_some_and(|rows| rows.depth != 0)
    }

    pub(crate) fn kuna_target_encoding(&self) -> Option<(i32, u64)> {
        self.target_encoding
    }
    pub(crate) fn kuna_set_target_encoding(&mut self, encoding: Option<(i32, u64)>) {
        if self.target_encoding.is_none() {
            self.target_encoding = encoding;
        }
    }

    /// (kuna) Attach a trivial (non-override) model to a hand-built table (C++
    /// `JumpTable::kunaSetTrivialModel`, `jumptable.cc`).
    ///
    /// The lowered-switch install manufactures the `addresstable`/`label`/
    /// `block2addr` directly from the recovered cascade, so the table never goes
    /// through `recoverModel`.  A [`JumpModelTrivial`] makes the model-bearing
    /// queries (`isOverride`, the `clear` path) behave as for a recovered switch
    /// without re-deriving anything from the BRANCHIND.
    pub fn kuna_set_trivial_model(&mut self) {
        self.jmodel = Some(Box::new(JumpModelTrivial::new()));
    }

    /// (kuna) Append one explicit (target-start, out-edge-index, label) entry to
    /// a hand-built table (the install's `addBlockToSwitch` analog, but taking the
    /// target block's start address + out-edge index directly so the caller need
    /// not re-resolve them through `getParent()->sizeOut()`).
    pub fn kuna_push_entry(&mut self, target_start: Address, out_index: int4, lab: uintb) {
        self.addresstable.push(target_start);
        self.last_block = out_index;
        self.block2addr
            .push(IndexPair::new(out_index, self.addresstable.len() as int4 - 1));
        self.label.push(lab);
    }

    /// (kuna) Finalize a hand-built table: sort `block2addr` (by out-edge then
    /// address index, the `switchOver` post-condition the structurer/printer rely
    /// on) and record the default out-edge.
    pub fn kuna_finalize(&mut self, default_out_index: int4) {
        self.block2addr.sort();
        self.default_block = default_out_index;
        self.partial_table = false;
    }

    /// (kuna) Mark/query whether case labels should render as signed integers.
    pub fn kuna_set_signed_labels(&mut self, signed: bool) {
        self.kuna_signed_labels = signed;
    }

    /// (kuna) Whether case labels for this table render as signed integers.
    pub fn kuna_has_signed_labels(&self) -> bool {
        self.kuna_signed_labels
    }

    /// (kuna) Record the recovered switch-variable storage for a synthetic
    /// lowered-switch table (consumed by `kuna_repair_lowered_switch_inputs`).
    pub fn kuna_set_lowered_var(&mut self, addr: Address, size: int4) {
        self.kuna_lowered_var = Some((addr, size));
    }

    /// (kuna) The recorded lowered-switch variable storage, if this is a
    /// synthetic lowered-switch table; `None` on naturally-recovered tables.
    pub fn kuna_lowered_var(&self) -> Option<&(Address, int4)> {
        self.kuna_lowered_var.as_ref()
    }

    /// Return the size of the address table for \b this jump-table
    /// (C++ `numEntries`).
    pub fn num_entries(&self) -> int4 {
        self.addresstable.len() as int4
    }

    /// Get bits of switch variable consumed by \b this table
    /// (C++ `getSwitchVarConsume`).
    pub fn get_switch_var_consume(&self) -> uintb {
        self.switch_var_consume
    }

    /// Get the out-edge corresponding to the \e default switch destination
    /// (C++ `getDefaultBlock`).
    pub fn get_default_block(&self) -> int4 {
        self.default_block
    }

    /// (kuna) The number of CBRANCH guards the recovered model recorded on the
    /// switch index; 0 when the table is not bounded by a range guard.
    pub fn kuna_guard_count(&self) -> int4 {
        self.kuna_guard_count
    }

    /// Get the address of the BRANCHIND for the switch (C++ `getOpAddress`).
    pub fn get_op_address(&self) -> &Address {
        &self.opaddress
    }

    /// Get the BRANCHIND PcodeOp (C++ `getIndirectOp`).
    pub fn get_indirect_op(&self) -> Option<OpId> {
        self.indirect
    }

    /// Set the BRANCHIND PcodeOp (C++ `setIndirectOp`).
    pub fn set_indirect_op(&mut self, fd: &Funcdata, ind: OpId) {
        self.opaddress = fd.obank().get(ind).unwrap().get_addr().clone();
        self.indirect = Some(ind);
    }

    /// Set the BRANCHIND PcodeOp with its address supplied directly (C++
    /// `setIndirectOp`, for callers already holding the op's address while
    /// `&mut self` aliases the function — the recovery chain's `linkJumpTable`/
    /// `truncatedFlow`).
    pub fn set_indirect_op_addr(&mut self, ind: OpId, addr: Address) {
        self.opaddress = addr;
        self.indirect = Some(ind);
    }

    /// Get the display format for integer cases (C++ `getDisplayFormat`).
    pub fn get_display_format(&self) -> uint4 {
        self.display_format
    }

    /// Set the display format to use for integer case values (C++ `setDisplayFormat`).
    pub fn set_display_format(&mut self, format: uint4) {
        self.display_format = format;
    }

    /// Get the i-th address table entry (C++ `getAddressByIndex`).
    pub fn get_address_by_index(&self, i: int4) -> Address {
        self.addresstable[i as usize].clone()
    }

    /// Get number of times a recovery has been attempted (C++ `getRecoverCount`).
    pub fn get_recover_count(&self) -> int4 {
        self.recover_count
    }

    /// Record that another round of recovery is being attempted
    /// (C++ `incrementRecoveryCount`).
    pub fn increment_recovery_count(&mut self) {
        self.recover_count += 1;
    }

    /// Set the \e default jump-table target to be the last address in the table
    /// (C++ `setLastAsDefault`, `jumptable.cc:2652`).
    pub fn set_last_as_default(&mut self) {
        self.default_block = self.last_block;
    }

    /// Set out-edge of the switch destination considered to be \e default
    /// (C++ `setDefaultBlock`).
    pub fn set_default_block(&mut self, bl: int4) {
        self.default_block = bl;
    }

    /// Set whether LOAD records should be collected (C++ `setLoadCollect`).
    pub fn set_load_collect(&mut self, val: bool) {
        self.collectloads = val;
    }

    /// Mark that the \e default block is a folded CBRANCH target (C++ `setFoldedDefault`).
    pub fn set_folded_default(&mut self) {
        self.default_is_folded = true;
    }

    /// Return \b true if the \e default block is a folded CBRANCH target
    /// (C++ `hasFoldedDefault`).
    pub fn has_folded_default(&self) -> bool {
        self.default_is_folded
    }

    /// Given a \e case index, get its label (C++ `getLabelByIndex`).
    pub fn get_label_by_index(&self, index: int4) -> uintb {
        self.label[index as usize]
    }

    /// (kuna `switchmerge`) The out-edge of the BRANCHIND that the switch
    /// value `value` takes, comparing labels under `mask`: the edge of the
    /// entry labelled `value`, else the default edge.  `None` when entries
    /// with that label go to different edges, or no edge is known.
    pub fn kuna_out_for_label(&self, value: uintb, mask: uintb) -> Option<int4> {
        if self.label.len() != self.addresstable.len() || self.label.contains(&NO_LABEL) {
            return None;
        }
        let mut out = None;
        for ip in self.block2addr.iter() {
            if self.label[ip.address_index as usize] & mask != value & mask {
                continue;
            }
            if out.is_some_and(|o| o != ip.block_position) {
                return None;
            }
            out = Some(ip.block_position);
        }
        out.or((self.default_block >= 0).then_some(self.default_block))
    }

    /// Force a given basic-block to be a switch destination
    /// (C++ `JumpTable::addBlockToSwitch`, `jumptable.cc:2663`).
    pub fn add_block_to_switch(&mut self, fd: &Funcdata, bl: BlockId, lab: uintb) -> KunaResult<()> {
        self.addresstable.push(block_get_start(&fd.bblocks_ref().arena, bl));
        let parent = fd
            .obank()
            .get(self.indirect.unwrap())
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("addBlockToSwitch: BRANCHIND has no parent"))?;
        // The block WILL be added to the end of the out-edges
        self.last_block = fd.bblocks_ref().block(parent).size_out();
        self.block2addr
            .push(IndexPair::new(self.last_block, self.addresstable.len() as int4 - 1));
        self.label.push(lab);
        Ok(())
    }

    /// Return the number of address table entries that target the given block
    /// (C++ `JumpTable::numIndicesByBlock`, `jumptable.cc:2588`).
    pub fn num_indices_by_block(&self, fd: &Funcdata, bl: BlockId) -> KunaResult<int4> {
        let pos = self.block2_position(fd, bl)?;
        // equal_range over block2addr by compareByPosition
        let mut count = 0;
        for ip in self.block2addr.iter() {
            if ip.block_position == pos {
                count += 1;
            }
        }
        Ok(count)
    }

    /// (kuna) The address indices of every entry targeting `bl`, in the order
    /// [`get_index_by_block`](Self::get_index_by_block) counts them.
    pub fn kuna_indices_by_block(&self, fd: &Funcdata, bl: BlockId) -> KunaResult<Vec<int4>> {
        let pos = self.block2_position(fd, bl)?;
        Ok(self.block2addr.iter().filter(|ip| ip.block_position == pos).map(|ip| ip.address_index).collect())
    }

    /// Get the index of the i-th address table entry corresponding to the given
    /// block (C++ `JumpTable::getIndexByBlock`, `jumptable.cc:2635`).
    pub fn get_index_by_block(&self, fd: &Funcdata, bl: BlockId, i: int4) -> KunaResult<int4> {
        let block_pos = self.block2_position(fd, bl)?;
        let mut count = 0;
        // block2addr is sorted by IndexPair order; iterate in order.
        for ip in self.block2addr.iter() {
            if ip.block_position == block_pos {
                if count == i {
                    return Ok(ip.address_index);
                }
                count += 1;
            }
        }
        Err(KunaError::lowlevel("Could not get jumptable index for block"))
    }

    /// Convert a basic-block to an out-edge index from the switch
    /// (C++ `JumpTable::block2Position`, `jumptable.cc:2492`).
    fn block2_position(&self, fd: &Funcdata, bl: BlockId) -> KunaResult<int4> {
        let parent = fd
            .obank()
            .get(self.indirect.unwrap())
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("block2Position: BRANCHIND has no parent"))?;
        let size_in = fd.bblocks_ref().block(bl).size_in();
        let mut position = 0;
        while position < size_in {
            if fd.bblocks_ref().block(bl).get_in(position) == parent {
                break;
            }
            position += 1;
        }
        if position == size_in {
            return Err(KunaError::lowlevel("Requested block, not in jumptable"));
        }
        Ok(fd.bblocks_ref().block(bl).get_in_rev_index(position))
    }

    /// Set out-edge of the last entry to the default; trivial-switch mapping
    /// (C++ `JumpTable::trivialSwitchOver`, `jumptable.cc:2744`).
    pub fn trivial_switch_over(&mut self, fd: &Funcdata) -> KunaResult<()> {
        self.block2addr.clear();
        self.block2addr.reserve(self.addresstable.len());
        let parent = fd
            .obank()
            .get(self.indirect.unwrap())
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("trivialSwitchOver: BRANCHIND has no parent"))?;
        let nout = fd.bblocks_ref().block(parent).size_out();
        if nout as usize != self.addresstable.len() {
            return Err(KunaError::lowlevel(
                "Trivial addresstable and switch block size do not match",
            ));
        }
        for i in 0..nout {
            // Addresses corresponds exactly to out-edges of switch block
            self.block2addr.push(IndexPair::new(i, i));
        }
        self.last_block = nout - 1;
        self.default_block = -1; // Trivial case does not have default case
        Ok(())
    }

    /// Set the BRANCHIND input to the unnormalized switch variable, eliding the
    /// address computation (C++ `JumpTable::foldInNormalization`,
    /// `jumptable.cc:2724`).
    ///
    /// STUB(W5): `minimalmask`/nzmask exist, but this calls
    /// `jmodel->foldInNormalization`, whose `JumpBasic` body needs the model
    /// state (`switchvn`) recovered by the W5-dependent `recoverModel`.  The
    /// driver is faithful; the model body returns the stub `Err`.
    pub fn fold_in_normalization(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        let indirect = self.indirect.unwrap();
        let model = self
            .jmodel
            .as_mut()
            .ok_or_else(|| KunaError::lowlevel("foldInNormalization: no model"))?;
        let switchvn = model.fold_in_normalization(fd, indirect)?;
        if let Some(switchvn) = switchvn {
            // If possible, mark up the switch variable as not fully consumed so
            // that subvariable flow can truncate it.
            let nz = fd.vbank().get(switchvn).unwrap().get_nz_mask();
            self.switch_var_consume = kuna_base::address::minimalmask(nz);
            let sz = fd.vbank().get(switchvn).unwrap().get_size();
            if self.switch_var_consume >= kuna_base::address::calc_mask(sz) {
                // If mask covers everything
                if fd.vbank().get(switchvn).unwrap().is_written() {
                    let op = fd.vbank().get(switchvn).unwrap().get_def().unwrap();
                    if fd.obank().get(op).unwrap().code() == OpCode::CPUI_INT_SEXT {
                        // Check for a signed extension; assume the extension is
                        // not consumed
                        let in0 = fd.obank().get(op).unwrap().get_in(0).unwrap();
                        let isz = fd.vbank().get(in0).unwrap().get_size();
                        self.switch_var_consume = kuna_base::address::calc_mask(isz);
                    }
                }
            }
        }
        Ok(())
    }

    /// Hide any guard code for \b this switch (C++ `foldInGuards`).
    pub fn fold_in_guards(&mut self, fd: &mut Funcdata) -> KunaResult<bool> {
        let mut model = self
            .jmodel
            .take()
            .ok_or_else(|| KunaError::lowlevel("foldInGuards: no model"))?;
        let res = model.fold_in_guards(fd, self);
        self.jmodel = Some(model);
        res
    }

    /// Check if the given PcodeOp still seems reachable in its function
    /// (C++ `JumpTable::isReachable`, `jumptable.cc:2509`).
    pub fn is_reachable(fd: &Funcdata, op: OpId) -> bool {
        let mut parent = match fd.obank().get(op).unwrap().get_parent() {
            None => return true,
            Some(p) => p,
        };
        for _ in 0..2 {
            // Only check two levels
            if fd.bblocks_ref().block(parent).size_in() != 1 {
                return true;
            }
            let bl = fd.bblocks_ref().block(parent).get_in(0);
            if fd.bblocks_ref().block(bl).size_out() != 2 {
                continue; // Check if -bl- looks like it contains a guard
            }
            let cbranch = match fd.bb_op_tail(bl) {
                None => continue,
                Some(c) => c,
            };
            if fd.obank().get(cbranch).unwrap().code() != OpCode::CPUI_CBRANCH {
                continue;
            }
            let vn = fd.obank().get(cbranch).unwrap().get_in(1).unwrap(); // Get the boolean variable
            if !fd.vbank().get(vn).unwrap().is_constant() {
                continue; // Has the guard collapsed
            }
            let mut trueslot =
                if fd.obank().get(cbranch).unwrap().is_boolean_flip() { 0 } else { 1 };
            if fd.vbank().get(vn).unwrap().get_offset() == 0 {
                trueslot = 1 - trueslot;
            }
            if fd.bblocks_ref().block(bl).get_out(trueslot) != parent {
                // If the remaining path does not lead to -op-
                return false; // op is not reachable
            }
            parent = bl;
        }
        true
    }

    /// Borrow the recovered address table.
    pub fn address_table(&self) -> &[Address] {
        &self.addresstable
    }

    pub(crate) fn out_edge_for_address(&self, address: &Address) -> Option<int4> {
        let index = self.addresstable.iter().position(|dest| dest == address)? as int4;
        self.block2addr.iter().find(|pair| pair.address_index == index)
            .map(|pair| pair.block_position)
    }

    /// Flow proved the complete address set. Use those addresses as case labels.
    pub(crate) fn set_flow_addresses(&mut self, addresses: Vec<Address>) {
        self.clear();
        self.addresstable = addresses;
        self.kuna_set_trivial_model();
        self.flow_addresses_proven = true;
    }

    /// Borrow the recovered load points.
    pub fn load_points(&self) -> &[LoadTable] {
        &self.loadpoints
    }

    /// Clear instance-specific data for \b this jump-table
    /// (C++ `JumpTable::clear`, `jumptable.cc:2890`).
    pub fn clear(&mut self) {
        self.clear_saved_model();
        let is_override = self.jmodel.as_ref().map(|m| m.is_override()).unwrap_or(false);
        if is_override {
            if let Some(m) = self.jmodel.as_mut() {
                m.clear();
            }
        } else {
            self.jmodel = None;
        }
        self.addresstable.clear();
        self.block2addr.clear();
        self.last_block = -1;
        self.label.clear();
        self.loadpoints.clear();
        self.row_loads = None;
        self.indirect = None;
        self.switch_var_consume = !0u64;
        self.default_block = -1;
        self.default_pinned = false;
        self.case_values.clear();
        self.recover_count = 0;
        self.partial_table = false;
        self.flow_addresses_proven = false;
        // -opaddress- -maxtablesize- -collectloads- are permanent
    }

    /// Save off current model and prepare for instantiating a new model
    /// (C++ `JumpTable::saveModel`, `jumptable.cc:2379`).
    fn save_model(&mut self) {
        // origmodel = jmodel; jmodel = 0  (delete prior origmodel)
        self.origmodel = self.jmodel.take();
    }

    /// Restore any saved model as the current model
    /// (C++ `JumpTable::restoreSavedModel`, `jumptable.cc:2388`).
    fn restore_saved_model(&mut self) {
        self.jmodel = self.origmodel.take();
    }

    /// Clear any saved model (C++ `JumpTable::clearSavedModel`, `jumptable.cc:2397`).
    fn clear_saved_model(&mut self) {
        self.origmodel = None;
    }

    /// Convert addresses in \b this table to actual targeted basic-blocks
    /// (C++ `JumpTable::switchOver`, `jumptable.cc:2678`).
    ///
    /// `target` resolves an [`Address`] to the [`OpId`] starting its block (the
    /// `FlowInfo::target` surface, provided by the caller).
    pub fn switch_over<F>(&mut self, fd: &Funcdata, target: F) -> KunaResult<()>
    where
        F: Fn(&Address) -> KunaResult<OpId>,
    {
        self.block2addr.clear();
        self.block2addr.reserve(self.addresstable.len());
        let parent = fd
            .obank()
            .get(self.indirect.unwrap())
            .unwrap()
            .get_parent()
            .ok_or_else(|| KunaError::lowlevel("switchOver: BRANCHIND has no parent"))?;

        for i in 0..self.addresstable.len() {
            let addr = self.addresstable[i].clone();
            let op = target(&addr)?;
            let tmpbl = fd
                .obank()
                .get(op)
                .unwrap()
                .get_parent()
                .ok_or_else(|| KunaError::lowlevel("switchOver: target op has no parent"))?;
            let nout = fd.bblocks_ref().block(parent).size_out();
            let mut pos = 0;
            while pos < nout {
                if fd.bblocks_ref().block(parent).get_out(pos) == tmpbl {
                    break;
                }
                pos += 1;
            }
            if pos == nout {
                return Err(KunaError::lowlevel("Jumptable destination not linked"));
            }
            self.block2addr.push(IndexPair::new(pos, i as int4));
        }
        self.last_block = self.block2addr.last().unwrap().block_position; // Out-edge of last address
        self.block2addr.sort();

        self.default_block = -1; // There is no default case initially
        let mut maxcount = 1; // If the maxcount is less than 2
        let mut idx = 0;
        while idx < self.block2addr.len() {
            let cur_pos = self.block2addr[idx].block_position;
            let mut count = 0;
            while idx < self.block2addr.len() && self.block2addr[idx].block_position == cur_pos {
                count += 1;
                idx += 1;
            }
            if count > maxcount {
                maxcount = count;
                self.default_block = cur_pos;
            }
        }
        if self.kuna_return_default().is_some() {
            self.default_block = self.last_block;
        }
        Ok(())
    }

    /// Try to recover each model in turn until one matches the BRANCHIND
    /// (C++ `JumpTable::recoverModel`, `jumptable.cc:2408`).
    ///
    /// Walks `JumpBasic` then `JumpBasic2` (the `JumpAssisted`/CALLOTHER model is
    /// the `jumpassist` userop family — `// STUB(W4)`, recorded as a loss).  Each
    /// model's `recoverModel` emulation-drives the index range over the landed
    /// [`EmulateFunction`].  (kuna) A basic model rejected because it cannot
    /// label the matched flow-time `rows` ends the walk with no model.
    fn recover_model(
        &mut self,
        fd: &mut Funcdata,
        rows: Option<Rc<LabelRows>>,
    ) -> KunaResult<()> {
        let max_table_size = fd.get_arch().max_jumptable_size;
        let indirect = self.indirect.unwrap();
        if let Some(model) = self.jmodel.as_mut() {
            if model.is_override() {
                // Preexisting override model: re-run its recoverModel.
                let mut m = self.jmodel.take().unwrap();
                let r = m.recover_model(fd, indirect, 0, max_table_size);
                self.jmodel = Some(m);
                r?;
                return Ok(());
            }
            // Otherwise this is an old attempt we should remove.
            self.jmodel = None;
        }
        // STUB(W4): the CALLOTHER `JumpAssisted` (jumpassist userop) model — not
        // yet ported (needs pcodeinjectlib/ExecutablePcode).  Recorded as a loss;
        // the basic models cover the corpus switches.

        // Try the basic model.
        let mut jbasic = JumpBasicModel::new();
        jbasic.label_rows = rows;
        jbasic.is_partial = self.partial_table;
        let basic_ok = jbasic.recover_model(fd, indirect, self.addresstable.len() as uint4, max_table_size)?;
        if crate::decompile_drive::deadline_passed_in("jump-table basic model") {
            self.jmodel = None;
            return Ok(());
        }
        // Stash the basic model's path-meld for model 2's piggyback.
        let basic_path = jbasic.get_path_meld().clone();
        if basic_ok {
            self.kuna_guard_count = jbasic.selectguards.len() as int4;
            self.jmodel = Some(Box::new(jbasic));
            return Ok(());
        }
        if jbasic.rows_rejected {
            self.drop_model_for_rows(fd, true);
            return Ok(());
        }
        // Try model 2 (default-path).
        let mut jbasic2 = JumpBasicModel::new_model2();
        jbasic2.is_partial = self.partial_table;
        jbasic2.initialize_start(&basic_path);
        let m2_ok = jbasic2.recover_model(fd, indirect, self.addresstable.len() as uint4, max_table_size)?;
        if crate::decompile_drive::deadline_passed_in("jump-table default-path model") {
            self.jmodel = None;
            return Ok(());
        }
        if m2_ok {
            self.kuna_guard_count = jbasic2.selectguards.len() as int4;
            self.jmodel = Some(Box::new(jbasic2));
            return Ok(());
        }
        // (kuna) Neither value-range model could bound the destination.  When
        // `option constselectjump on`, or for a table staged again after flow
        // re-entered the code before it, the destination may still be a select over
        // constants -- a set both models prune away at the MULTIEQUAL rather than
        // lose.  See `p2_lift/kuna_constselectjump.rs`.
        if self.kuna_admits_const_select(fd.get_arch().const_select_jump) {
            let mut jconst = crate::kuna_constselectjump::JumpModelConstSelect::new();
            if self.reentered {
                jconst.kuna_admit_return(self.target_encoding);
            }
            if jconst.recover_model(fd, indirect, self.addresstable.len() as uint4, max_table_size)?
            {
                self.jmodel = Some(Box::new(jconst));
                return Ok(());
            }
        }
        // No model matched.
        self.jmodel = None;
        Ok(())
    }

    /// Recover the raw jump-table addresses (C++ `JumpTable::recoverAddresses`,
    /// `jumptable.cc:2773`).
    pub fn recover_addresses(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        self.recover_model(fd, None)?;
        if self.jmodel.is_none() {
            return Err(KunaError::lowlevel(format!(
                "Could not recover jumptable at {:?}. Too many branches",
                self.opaddress
            )));
        }
        if self.jmodel.as_ref().unwrap().get_table_size() == 0 {
            return Err(KunaError::lowlevel(format!(
                "Jumptable with 0 entries at {:?}",
                self.opaddress
            )));
        }
        let first_load = self.loadpoints.len();
        self.build_checked_addresses(fd)?;
        if self.jmodel.as_mut().is_some_and(|model| model.take_rebuild()) {
            self.loadpoints.truncate(first_load);
            self.build_checked_addresses(fd)?;
        }
        // (kuna) A guard-bounded table may be longer than `jumptablemax`; the
        // cap then applies to the code it reaches and to the slots it reads.
        let max_table_size = fd.get_arch().max_jumptable_size as usize;
        let values = self.addresstable.len();
        if values > max_table_size {
            let targets = self.addresstable.iter().collect::<std::collections::BTreeSet<_>>().len();
            if targets > max_table_size || values > GUARDED_VALUES_PER_SLOT * self.read_slots().max(targets) {
                return Err(KunaError::lowlevel(format!(
                    "Could not recover jumptable at {:?}. Too many branches",
                    self.opaddress
                )));
            }
        }
        Ok(())
    }

    /// (kuna) The distinct table entries the emulated values read.
    fn read_slots(&self) -> usize {
        self.row_loads.as_ref().map_or(0, |rows| rows.reached.iter().map(|t| t.num.max(0) as usize).sum())
    }

    /// Build the address table from the model and sanity-check it (the body
    /// of C++ `JumpTable::recoverAddresses` after the model is recovered).
    fn build_checked_addresses(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        let indirect = self.indirect.unwrap();
        if self.collectloads {
            let mut loadcounts: Vec<int4> = Vec::new();
            let mut addresstable = std::mem::take(&mut self.addresstable);
            let mut loadpoints = std::mem::take(&mut self.loadpoints);
            let model = self.jmodel.as_ref().unwrap();
            let r = model.build_addresses(
                fd,
                indirect,
                &mut addresstable,
                Some(&mut loadpoints),
                Some(&mut loadcounts),
            );
            self.addresstable = addresstable;
            self.loadpoints = loadpoints;
            r?;
            crate::decompile_drive::deadline_passed_in("jump-table address emulation");
            let reached = self.loadpoints.clone();
            let bounded = self.flow_bounded_values(fd);
            let rows = self.addresstable.clone();
            self.sanity_check(fd, Some(&loadcounts))?;
            let cut = self.cut_rows_dispatched(fd, bounded, loadcounts.len());
            self.refuse_part_of_a_table(fd, &rows, &reached, &loadcounts, &cut)?;
            self.row_loads =
                Self::kept_row_loads(reached, &loadcounts, self.addresstable.len(), &cut);
            LoadTable::collapse_table(&mut self.loadpoints);
        } else {
            let mut loadcounts: Vec<int4> = Vec::new();
            let mut loads: Vec<LoadTable> = Vec::new();
            let mut addresstable = std::mem::take(&mut self.addresstable);
            let model = self.jmodel.as_ref().unwrap();
            let r = model.build_addresses(
                fd,
                indirect,
                &mut addresstable,
                Some(&mut loads),
                Some(&mut loadcounts),
            );
            self.addresstable = addresstable;
            r?;
            crate::decompile_drive::deadline_passed_in("jump-table address emulation");
            let bounded = self.flow_bounded_values(fd);
            let rows = self.addresstable.clone();
            self.sanity_check(fd, None)?;
            let cut = self.cut_rows_dispatched(fd, bounded, loadcounts.len());
            self.refuse_part_of_a_table(fd, &rows, &loads, &loadcounts, &cut)?;
            self.row_loads =
                Self::kept_row_loads(loads, &loadcounts, self.addresstable.len(), &cut);
        }
        Ok(())
    }

    /// (kuna) Fail when the sanity check cut a row the code may dispatch and
    /// the cut is not the table's end, so the kept rows are only the entries
    /// kuna could read. `rows`, `loads` and `loadcounts` are the emulated table,
    /// `cut` is [`Self::cut_rows_dispatched`]'s answer for its cut rows.
    ///
    /// Cutting is right for a mask wider than a read-only table: the word past
    /// the end is no entry. It is not when
    ///   - a load-time fixup writes that word (`{ keep, free }`, `free` imported);
    ///   - the table is in memory the program can write, where a store can fill
    ///     the word, in an image that says which memory that is: one that holds
    ///     the jump itself in read-only memory (`.data.rel.ro` is constant also
    ///     where the image does not protect it, as in an object file);
    ///   - the first row and a later cut one are functions' entries, so a null
    ///     between them is a hole in a table of functions.
    ///
    /// A table of the function's own labels, as a computed `goto` reads, is a
    /// complete switch wherever it is, unless a cut row is a label too.
    fn refuse_part_of_a_table(
        &self,
        fd: &Funcdata,
        rows: &[Address],
        loads: &[LoadTable],
        loadcounts: &[int4],
        cut: &[bool],
    ) -> KunaResult<()> {
        let Some(first_cut) = cut.iter().position(|&dispatched| dispatched) else { return Ok(()) };
        let kept = self.addresstable.len();
        let arch = fd.get_arch();
        let entry = |row: usize| loads.get(usize::try_from(*loadcounts.get(row)?).ok()?.checked_sub(1)?);
        let read_only = |at: &Address| {
            arch.query_global_range_properties(at) & crate::varnode::varnode_flags::readonly != 0
        };
        let owner = arch.function_owner(fd.get_address());
        let label = |row: &Address| {
            let home = fd.get_address();
            // A Thumb function's own symbol may be a byte past its entry (the mode bit).
            owner.as_ref().is_some_and(|owner| owner(row.get_offset()) == owner(home.get_offset() | 1))
                && row != home
                && arch.in_section_of(home, row)
        };
        let cut_rows = || rows[kept..].iter().zip(cut).filter(|&(_, &dispatched)| dispatched).map(|(row, _)| row);
        if rows[..kept].iter().any(label) && !cut_rows().any(label) {
            return Ok(());
        }
        let filled = entry(kept + first_cut).is_some_and(|word| {
            arch.loader.as_ref().and_then(|loader| loader.try_borrow().ok()).is_some_and(|loader| {
                loader.is_unresolved_fixup(&word.addr, word.size.max(0) as u32)
            })
        });
        let relocated_const = |at: &Address| {
            let names = arch.loader.as_ref().and_then(|loader| Some(loader.try_borrow().ok()?.kuna_section_names()));
            names.is_some_and(|names| {
                names.iter().any(|(vma, size, name)| {
                    at.get_offset().wrapping_sub(*vma) < *size && name.starts_with(".data.rel.ro")
                })
            })
        };
        let writable = read_only(&self.opaddress)
            && entry(0).is_some_and(|word| !read_only(&word.addr) && !relocated_const(&word.addr));
        let hole = || {
            owner.as_ref().is_some_and(|owner| {
                let function = |row: &Address| owner(row.get_offset()) == Some(row.get_offset());
                function(&rows[0]) && cut_rows().any(function)
            })
        };
        if filled || writable || hole() {
            return Err(KunaError::lowlevel("Only a part of the jumptable could be read"));
        }
        Ok(())
    }

    /// (kuna) The flow-time basic model's values, before the sanity check
    /// truncates them, when its range is narrower than its variable's full
    /// width, so that a guard or a mask bounds every row it emulates.
    fn flow_bounded_values(&self, fd: &Funcdata) -> Option<Box<dyn JumpValues>> {
        let model = self
            .jmodel
            .as_ref()
            .and_then(|m| m.as_any().downcast_ref::<JumpBasicModel>())?;
        let jrange = model.jrange.as_ref()?;
        let size = fd.vbank().get(jrange.get_start_varnode()?)?.get_size();
        let rows = model.get_table_size().max(0) as uintb;
        1u64.checked_shl(8 * size.max(0) as u32)
            .is_none_or(|full| rows < full)
            .then(|| jrange.clone_box())
    }

    /// (kuna) For each of the `emulated` rows the sanity check cut from a
    /// `bounded` range, whether the code may still dispatch it: a cut row is
    /// dispatched unless a guard on its path sends it away from the switch.
    /// No cut row is dispatched when the range is not bounded.
    fn cut_rows_dispatched(
        &self,
        fd: &Funcdata,
        bounded: Option<Box<dyn JumpValues>>,
        emulated: usize,
    ) -> Vec<bool> {
        let kept = self.addresstable.len();
        let model = self
            .jmodel
            .as_ref()
            .and_then(|m| m.as_any().downcast_ref::<JumpBasicModel>());
        match (bounded, model) {
            (_, Some(model)) if model.run_on => Vec::new(),
            (Some(values), Some(model)) if kept < emulated => {
                model.values_pass_guards(fd, values, kept)
            }
            _ => Vec::new(),
        }
    }

    /// (kuna) The loads behind the rows the code dispatches, when the model
    /// counted its loads row by row: the first `rows` rows, plus each cut row
    /// after them that `cut` marks as dispatched.
    fn kept_row_loads(
        loads: Vec<LoadTable>,
        loadcounts: &[int4],
        rows: usize,
        cut: &[bool],
    ) -> Option<RowLoads> {
        let counts = loadcounts.get(..rows)?;
        let kept = *counts.last()? as usize;
        let depth = counts
            .iter()
            .scan(0, |prev, &count| Some(count - std::mem::replace(prev, count)))
            .max()? as usize;
        let mut reached = loads.clone();
        LoadTable::collapse_table(&mut reached);
        let mut entries = loads[..kept.min(loads.len())].to_vec();
        for (row, _) in cut.iter().enumerate().filter(|&(_, &dispatched)| dispatched) {
            let row = rows + row;
            let (Some(&lo), Some(&hi)) = (loadcounts.get(row - 1), loadcounts.get(row)) else {
                break;
            };
            let span = lo.max(0) as usize..hi.max(0) as usize;
            entries.extend_from_slice(loads.get(span).unwrap_or_default());
        }
        LoadTable::collapse_table(&mut entries);
        Some(RowLoads { entries, reached, depth })
    }

    /// Recover jump-table addresses keeping track of a possible previous stage
    /// (C++ `JumpTable::recoverMultistage`, `jumptable.cc:2803`).
    ///
    /// STUB(W4/W5): the save/restore-on-failure control flow is faithful; the
    /// inner `recoverAddresses` needs the absent subsystems.
    pub fn recover_multistage(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        let previous_return = self.kuna_return_default().cloned();
        self.save_model();
        let oldaddresstable = std::mem::take(&mut self.addresstable);
        self.loadpoints.clear();
        let mut failure = None;
        match self.recover_addresses(fd) {
            Ok(()) if self.reentered => {
                let return_target = self.kuna_return_default();
                let mut targets: BTreeSet<_> = self.addresstable.iter()
                    .filter(|addr| Some(*addr) != return_target).cloned().collect();
                let count = targets.len();
                let lost_return = previous_return.is_some() && return_target.is_none();
                targets.extend(oldaddresstable.into_iter().filter(|addr| Some(addr) != previous_return.as_ref()));
                if targets.len() != count || lost_return {
                    self.addresstable = targets.into_iter().collect();
                    let offsets = self.addresstable.iter().map(|a| AddrSpace::byte_to_address(a.get_offset(), a.get_space().map_or(1, |s| s.get_word_size()))).collect();
                    self.jmodel = Some(Box::new(crate::kuna_constselectjump::JumpModelConstSelect::from_flow_targets(offsets, None)));
                    self.row_loads = None;
                    failure = Some(KunaError::lowlevel("Revalidation omitted a previously reached destination"));
                }
            }
            Ok(()) => {}
            Err(error) => {
                // C++ catches JumptableThunkError and LowlevelError identically:
                // restore the saved model and warn. (We do not yet distinguish
                // the thunk subclass; both downgrade to the same restore path.)
                self.restore_saved_model();
                self.addresstable = oldaddresstable;
                // fd->warning("Second-stage recovery error", indirect->getAddr())
                // STUB(W4): warning sink lives on Funcdata; recorded as a loss.
                // A re-entry retry reports its failure to the flow instead.
                if self.reentered {
                    failure = Some(error);
                }
            }
        }
        self.partial_table = false;
        self.clear_saved_model(); // Keep the new model if it was created successfully
        match failure { Some(error) => Err(error), None => Ok(()) }
    }

    /// (kuna) A second flow-time stage that again recovered a single address
    /// adopts the targets the late model recorded with the multistage hint, so
    /// flow follows every case of the table.
    pub fn kuna_adopt_multistage_targets(&mut self, targets: &[Address], restored_reentry: bool) -> bool {
        if self.addresstable.len() == 1 && targets.len() > 1
            && (!restored_reentry || targets.contains(&self.addresstable[0])) {
            self.addresstable = targets.to_vec();
            self.row_loads = None;
            return true;
        }
        false
    }

    /// Set manual override information on \b this jump-table
    /// (C++ `JumpTable::setOverride`, `jumptable.cc:2616`).
    ///
    /// STUB(W4): builds a `JumpBasicOverride`, which is a stub shell. Records the
    /// override intent on the table but cannot wire the model body yet.
    pub fn set_override(
        &mut self,
        _addrtable: &[Address],
        _naddr: &Address,
        _h: uintb,
        _sv: uintb,
    ) -> KunaResult<()> {
        Err(KunaError::lowlevel(
            "JumpTable::setOverride: JumpBasicOverride model needs DynamicHash + \
             EmulateFunction (W4/W5)",
        ))
    }

    /// Try to match the JumpTable model to the existing function
    /// (C++ `JumpTable::matchModel`, `jumptable.cc:2833`).
    ///
    /// A one-address flow-time table whose current model has more entries
    /// requests upstream's multistage restart ([`Self::request_multistage`]).
    /// Any other size mismatch keeps the flow-recovered addresses, and a row
    /// check decides which values may label them ([`Self::choose_label_values`]).
    pub fn match_model(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        if !self.is_recovered() {
            return Err(KunaError::lowlevel(
                "Trying to recover jumptable labels without addresses",
            ));
        }
        if self.flow_addresses_proven {
            return Ok(());
        }
        // Unless the model is an override, move model so we can create a current
        // instance.
        if self.jmodel.is_some() {
            if !self.jmodel.as_ref().unwrap().is_override() {
                self.save_model();
            } else {
                self.clear_saved_model();
                // fd->warning("Switch is manually overridden", opaddress) STUB(W4)
            }
        }
        let rows = self
            .origmodel
            .as_ref()
            .and_then(|m| m.as_any().downcast_ref::<JumpBasicModel>())
            .and_then(|m| LabelRows::new(m, &self.addresstable, self.row_loads.as_ref()))
            .map(|rows| Rc::new(rows.with_default(self.default_addresses())));
        self.recover_model(fd, rows.clone())?; // Create a current instance of the model
        // (kuna) Unlike upstream, keep labelling this pass: when the drive's
        // restart budget is spent, this pass is the one printed, under its own
        // restart warning rather than the model-drop one.
        let restarting = self.request_multistage(fd);
        if let Some(rows) = rows {
            self.choose_label_values(fd, &rows, !restarting);
        }
        Ok(())
    }

    /// The multistage restart of C++ `JumpTable::matchModel` (`jumptable.cc:2709`):
    /// a flow-time table of one address whose current model has more entries was
    /// not fully recovered during flow, so record the jump for a second recovery
    /// stage and request a restart.
    ///
    /// (kuna) The current model's own targets are recorded with the hint, since
    /// the second flow-time stage repeats the first one's view of the function
    /// and can recover the same single address. A jump is restarted at most once,
    /// and only when every value in the model's range passes the guards on its
    /// path (a range wider than the guards, as `switchguardbound` can recover,
    /// would turn guarded-out rows into cases) and every target is mapped and
    /// within the `0xffff` reach that `sanity_check` allows an intraprocedural
    /// table.
    fn request_multistage(&self, fd: &mut Funcdata) -> bool {
        let Some(model) = self.jmodel.as_ref() else { return false };
        if self.addresstable.len() != 1
            || model.get_table_size() <= 1
            || fd.get_override().query_multistage_jumptable(&self.opaddress)
        {
            return false;
        }
        let Some(indirect) = self.indirect else { return false };
        // The hint survives the restart under the address alone.
        if fd.shares_transfer_address(indirect) {
            return false;
        }
        let dispatched = model
            .as_any()
            .downcast_ref::<JumpBasicModel>()
            .and_then(|basic| Some(basic.values_pass_guards(fd, basic.jrange.as_ref()?.clone_box(), 0)));
        if !dispatched.is_some_and(|rows| !rows.is_empty() && rows.iter().all(|&row| row)) {
            return false;
        }
        let mut targets = Vec::new();
        if model.build_addresses(fd, indirect, &mut targets, None, None).is_err() || targets.len() <= 1 {
            return false;
        }
        let jump = self.opaddress.get_offset();
        if !targets.iter().all(|target| {
            let offset = target.get_offset();
            offset != 0
                && offset.abs_diff(jump) <= 0xffff
                && fd.get_arch().is_mapped_target(target)
        }) {
            return false;
        }
        fd.get_override_mut().insert_multistage_jump(self.opaddress.clone());
        fd.get_override_mut().insert_multistage_targets(self.opaddress.clone(), targets);
        fd.set_restart_pending(true);
        true
    }

    /// Choose the values that label \b this table after a late re-recovery:
    /// the flow-time values when the new model reproduces their rows, the new
    /// model's own values when they rebuild the table, and otherwise none (the
    /// model is dropped, so the trivial model labels each case by address).
    ///
    /// Stands in for the upstream multistage restart on a table mismatch that
    /// [`Self::request_multistage`] does not restart.
    fn choose_label_values(&mut self, fd: &mut Funcdata, rows: &LabelRows, warn: bool) {
        let indop = self.indirect.unwrap();
        let Some(model) = self
            .jmodel
            .as_ref()
            .and_then(|m| m.as_any().downcast_ref::<JumpBasicModel>())
        else {
            return;
        };
        match model.reproduces_rows(fd, indop, rows) {
            RowMatch::Exact => return,
            RowMatch::ThroughDefault => {
                self.default_pinned = true;
                return;
            }
            RowMatch::Rejected => {}
        }
        if model.rebuilds_rows(fd, indop, rows) {
            self.origmodel = None;
            return;
        }
        self.drop_model_for_rows(fd, warn);
    }

    /// The table addresses whose block is the current default destination.
    fn default_addresses(&self) -> Vec<Address> {
        self.block2addr
            .iter()
            .filter(|pair| self.default_block >= 0 && pair.block_position == self.default_block)
            .filter_map(|pair| self.addresstable.get(pair.address_index as usize).cloned())
            .collect()
    }

    /// Drop the model of a table whose flow-time rows no recovered model can
    /// label, so the trivial model labels each case by address: by the
    /// flow-time table values that reach it. `warn` adds the header warning; a
    /// pass that has requested a multistage restart is not the final one.
    fn drop_model_for_rows(&mut self, fd: &mut Funcdata, warn: bool) {
        self.case_values = self
            .block2addr
            .iter()
            .filter_map(|pair| {
                let address = self.addresstable.get(pair.address_index as usize)?;
                Some((pair.block_position, address.clone()))
            })
            .collect();
        self.case_values.sort();
        self.case_values.dedup();
        self.jmodel = None;
        if warn {
            fd.warning_header(
                "Switch model does not reproduce the recovered table; cases are labelled by address",
            );
        }
    }

    /// Recover the case labels for \b this jump-table
    /// (C++ `JumpTable::recoverLabels`, `jumptable.cc:2865`).
    ///
    /// STUB(W4/W5/W6): findUnnormalized/buildLabels on JumpBasic need
    /// `backup2Switch` (TypeOp reverse eval, W6) and the model state; the trivial
    /// fallback needs `recoverModel`/`buildAddresses` (W4). The two-phase
    /// structure is faithful.
    pub fn recover_labels(&mut self, fd: &mut Funcdata) -> KunaResult<()> {
        if let Some(mut model) = self.jmodel.take() {
            let orig_size = self.origmodel.as_ref().map(|m| m.get_table_size()).unwrap_or(0);
            model.find_unnormalized(fd, self.maxaddsub, self.maxleftright, self.maxext)?;
            let res = if self.origmodel.is_none() || orig_size == 0 {
                // orig is the model itself (C++ buildLabels(...,jmodel)).
                let mut addresstable = std::mem::take(&mut self.addresstable);
                let mut label = std::mem::take(&mut self.label);
                let r = model.build_labels(fd, &mut addresstable, &mut label, &*model);
                self.addresstable = addresstable;
                self.label = label;
                r
            } else {
                let orig = self.origmodel.take().unwrap();
                let mut addresstable = std::mem::take(&mut self.addresstable);
                let mut label = std::mem::take(&mut self.label);
                let r = model.build_labels(fd, &mut addresstable, &mut label, &*orig);
                self.addresstable = addresstable;
                self.label = label;
                self.origmodel = Some(orig);
                r
            };
            self.jmodel = Some(model);
            res?;
        } else {
            // Trivial fallback (jumptable.cc:2878): the model could not be
            // recovered, but the addresses came from flow.
            let mut tm = JumpModelTrivial::new();
            let indirect = self.indirect.unwrap();
            let max = fd.get_arch().max_jumptable_size;
            tm.recover_model(fd, indirect, self.addresstable.len() as uint4, max)?;
            let mut addresstable = std::mem::take(&mut self.addresstable);
            tm.build_addresses(fd, indirect, &mut addresstable, None, None)?;
            self.addresstable = addresstable;
            self.trivial_switch_over(fd)?;
            let mut addresstable = std::mem::take(&mut self.addresstable);
            let mut label = std::mem::take(&mut self.label);
            // origmodel is None in the trivial path.
            let r = tm.build_labels(fd, &mut addresstable, &mut label, &tm);
            self.addresstable = addresstable;
            self.label = label;
            self.jmodel = Some(Box::new(tm));
            r?;
            let parent = fd.obank().get(indirect).and_then(|op| op.get_parent());
            let blocks = fd.bblocks_ref();
            self.label_by_case_values(|pos, address| {
                let Some(parent) = parent.filter(|&bl| pos < blocks.block(bl).size_out()) else {
                    return false;
                };
                let BlockKind::Basic(bd) = blocks.block(blocks.block(parent).get_out(pos)).kind()
                else {
                    return false;
                };
                bd.cover.in_range(address, 1)
                    || fd
                        .obank()
                        .target_lower_bound(address)
                        .and_then(|op| fd.obank().get(op))
                        .is_some_and(|op| bd.cover.in_range(op.get_addr(), 1))
            });
        }
        self.clear_saved_model();
        Ok(())
    }

    /// (kuna) Relabel the trivial table of a dropped model: each out-edge by
    /// the flow-time table values that reach it, the values its selector
    /// computes, rather than by its block's start, which a block that took in
    /// lower-addressed code no longer shares with the table.  A value counts
    /// only where `covers` says the out-edge's block holds it; an out-edge
    /// with no such value keeps its block start.
    fn label_by_case_values(&mut self, covers: impl Fn(int4, &Address) -> bool) {
        if self.case_values.is_empty() {
            return;
        }
        let starts = std::mem::take(&mut self.addresstable);
        self.block2addr.clear();
        self.label.clear();
        for (pos, start) in (0..).zip(starts) {
            let mut values: Vec<Address> = self
                .case_values
                .iter()
                .filter(|(at, address)| *at == pos && covers(pos, address))
                .map(|(_, address)| address.clone())
                .collect();
            if values.is_empty() {
                values.push(start);
            }
            for address in values {
                self.block2addr.push(IndexPair::new(pos, self.addresstable.len() as int4));
                self.label.push(address.get_offset());
                self.addresstable.push(address);
            }
        }
    }

    /// Check if this jump-table requires an additional recovery stage
    /// (C++ `JumpTable::checkForMultistage`, `jumptable.cc:2865`).
    pub fn check_for_multistage(&mut self, fd: &Funcdata) -> KunaResult<bool> {
        if self.flow_addresses_proven || self.addresstable.len() != 1 {
            return Ok(false);
        }
        if self.partial_table {
            return Ok(false);
        }
        if self.indirect.is_none() {
            return Ok(false);
        }
        if self.recover_count > 1 {
            return Ok(false);
        }
        // A jump beside this one may have made the request before it was resolved.
        let Some(addr) = self
            .indirect
            .filter(|&op| !fd.shares_transfer_address(op))
            .and_then(|op| fd.obank().get(op))
            .map(|op| op.get_addr().clone())
        else {
            return Ok(false);
        };
        if fd.get_override().query_multistage_jumptable(&addr) {
            self.partial_table = true; // Mark that we need additional recovery
            return Ok(true);
        }
        Ok(false)
    }

    /// Perform a sanity check on recovered address targets
    /// (C++ `JumpTable::sanityCheck`, `jumptable.cc:2450`).
    ///
    /// The reachability/thunk control logic is ported faithfully; the inner
    /// `jmodel->sanityCheck` may need the loader (W4) for some models.
    pub fn sanity_check(
        &mut self,
        fd: &mut Funcdata,
        loadcounts: Option<&Vec<int4>>,
    ) -> KunaResult<()> {
        let indirect = self.indirect.unwrap();
        if self.jmodel.as_ref().unwrap().is_override() {
            return Ok(()); // Don't perform sanity check on an override
        }
        let sz = self.addresstable.len();

        if !JumpTable::is_reachable(fd, indirect) {
            self.partial_table = true; // If not reachable, mark as incomplete
        }
        if self.addresstable.len() == 1 {
            // One entry is likely some kind of thunk
            let mut isthunk = false;
            let addr = self.addresstable[0].clone();
            if addr.get_offset() == 0 {
                isthunk = true;
            } else {
                let addr2 = fd.obank().get(indirect).unwrap().get_addr().clone();
                let diff = if addr.get_offset() < addr2.get_offset() {
                    addr2.get_offset().wsub(addr.get_offset())
                } else {
                    addr.get_offset().wsub(addr2.get_offset())
                };
                if diff > 0xffff {
                    isthunk = true;
                }
            }
            if isthunk {
                return Err(KunaError::lowlevel("Likely thunk"));
            }
        }
        let mut model = self.jmodel.take().unwrap();
        let mut addresstable = std::mem::take(&mut self.addresstable);
        let mut loadpoints = std::mem::take(&mut self.loadpoints);
        let pass =
            model.sanity_check(fd, indirect, &mut addresstable, &mut loadpoints, loadcounts);
        self.addresstable = addresstable;
        self.loadpoints = loadpoints;
        self.jmodel = Some(model);
        if !pass? {
            return Err(KunaError::lowlevel("Jumptable did not pass sanity check"));
        }
        if sz != self.addresstable.len() {
            // If address table was resized
            // fd->warning("Sanity check requires truncation of jumptable", opaddress) STUB(W4)
        }
        Ok(())
    }

    /// Encode \b this jump-table as a \<jumptable> element
    /// (C++ `JumpTable::encode`, `jumptable.cc:2916`).
    pub fn encode(&self, encoder: &mut dyn Encoder) -> KunaResult<()> {
        if !self.is_recovered() {
            return Err(KunaError::lowlevel("Trying to save unrecovered jumptable"));
        }

        encoder.open_element(&ELEM_JUMPTABLE);
        if self.display_format != 0 {
            encoder.write_unsigned_integer(&ATTRIB_FORMAT, self.display_format as u64);
        }
        self.opaddress.encode(encoder)?;
        for i in 0..self.addresstable.len() {
            encoder.open_element(&ELEM_DEST);
            let spc = self.addresstable[i].get_space();
            let off = self.addresstable[i].get_offset();
            // C++: if (spc != (AddrSpace *)0) spc->encodeAttributes(...)
            if let Some(spc) = spc {
                spc.encode_attributes(encoder, off)?;
            }
            if i < self.label.len() && self.label[i] != NO_LABEL {
                encoder.write_unsigned_integer(&ATTRIB_LABEL, self.label[i]);
            }
            encoder.close_element(&ELEM_DEST);
        }
        if !self.loadpoints.is_empty() {
            for lp in self.loadpoints.iter() {
                lp.encode(encoder)?;
            }
        }
        if let Some(m) = &self.jmodel {
            if m.is_override() {
                m.encode(encoder)?;
            }
        }
        encoder.close_element(&ELEM_JUMPTABLE);
        Ok(())
    }

    /// Decode \b this jump-table from a \<jumptable> element
    /// (C++ `JumpTable::decode`, `jumptable.cc:2950`).
    ///
    /// STUB(W4): a `<basicoverride>` child instantiates `JumpBasicOverride`,
    /// which is a stub shell; that branch returns the precise `Err`. The address/
    /// label/loadtable parsing is fully ported.
    pub fn decode(&mut self, decoder: &mut dyn Decoder) -> KunaResult<()> {
        let elem_id = decoder.open_element_id(&ELEM_JUMPTABLE)?;
        if decoder.get_next_attribute_id()? == ATTRIB_FORMAT.get_id() {
            self.display_format = decoder.read_unsigned_integer()? as uint4;
        }
        self.opaddress = Address::decode(decoder)?;
        let mut missedlabel = false;
        loop {
            let sub_id = decoder.peek_element()?;
            if sub_id == 0 {
                break;
            }
            if sub_id == ELEM_DEST.get_id() {
                // C++: openElement(); scan attributes for ATTRIB_LABEL; then
                // Address::decode reads the (inline) space/offset attributes of
                // the same <dest>.  The C++ Address::decode goes through
                // VarnodeData::decodeFromAttributes; in the Rust element-based
                // address model we read the inline attributes directly and close
                // <dest> ourselves (after rewinding the attribute cursor that the
                // label scan advanced).
                let dest_id = decoder.open_element()?;
                let mut foundlabel = false;
                loop {
                    let attrib_id = decoder.get_next_attribute_id()?;
                    if attrib_id == 0 {
                        break;
                    }
                    if attrib_id == ATTRIB_LABEL.get_id() {
                        if missedlabel {
                            return Err(KunaError::lowlevel(
                                "Jumptable entries are missing labels",
                            ));
                        }
                        let lab = decoder.read_unsigned_integer()?;
                        self.label.push(lab);
                        foundlabel = true;
                        break;
                    }
                }
                if !foundlabel {
                    // No label attribute: no following entries may have a label
                    missedlabel = true;
                }
                decoder.rewind_attributes();
                let mut vdata = VarnodeData::default();
                vdata.decode_from_attributes(decoder)?;
                self.addresstable.push(vdata.get_addr());
                decoder.close_element(dest_id)?;
            } else if sub_id == ELEM_LOADTABLE.get_id() {
                let mut lt = LoadTable::single(Address::default(), 0);
                lt.decode(decoder)?;
                self.loadpoints.push(lt);
            } else if sub_id == ELEM_BASICOVERRIDE.get_id() {
                if self.jmodel.is_some() {
                    return Err(KunaError::lowlevel("Duplicate jumptable override specs"));
                }
                // jmodel = new JumpBasicOverride(this); jmodel->decode(decoder)
                return Err(KunaError::lowlevel(
                    "JumpTable::decode: <basicoverride> needs JumpBasicOverride (W4/W5)",
                ));
            } else {
                // Unknown child: the C++ has no else (the for-loop would spin),
                // but openElement consumed nothing; to avoid an infinite loop we
                // skip the element faithfully.
                let id = decoder.open_element()?;
                decoder.close_element_skipping(id)?;
            }
        }
        decoder.close_element(elem_id)?;

        if !self.label.is_empty() {
            while self.label.len() < self.addresstable.len() {
                self.label.push(NO_LABEL);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
