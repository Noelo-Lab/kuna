//! Port of `decompiler/cpp/kuna_regiongraph.{cc,hh}` (W7, item
//! `w7-s7-kuna-regiongraph`): the kuna-owned graph substrate for the angr
//! `RegionIdentifier` port (S7).
//!
//! This module is **not** part of upstream Ghidra.  It provides the mutable,
//! deterministic digraph machinery that `kuna_regionid` (the port of
//! angr/analyses/decompiler/region_identifier.py) collapses while identifying
//! single-entry regions.  The decompiler's own `BlockGraph` cannot serve:
//! region identification destructively merges and replaces nodes, and the
//! basic-block graph must never be mutated by an analysis-only pass.
//!
//! # Faithfulness
//!
//! The C++ is already a faithful angr port; this module transcribes it
//! structure-for-structure: iteration order, tie-breakers, and the panic-mode
//! heuristics are all preserved.  The whole point of the C++ file is the global
//! `(addr, ident)` strict weak order ([`KunaNodeOrder`]) that replaces Python
//! dict insertion order; that order is transcribed exactly.
//!
//! ## Node handles
//!
//! The C++ uses `KunaRegionNode *` both as identity (in pointer sets used for
//! *membership tests only*) and for ordering (via the `KunaNodeOrder`
//! comparator on the node's `(addr, ident)`).  Per ADR 0001 raw pointers
//! become arena ids: a [`KunaNodeId`] (a `u32` index into a [`KunaNodePool`])
//! replaces `KunaRegionNode *`.  Pointer identity is id equality; the
//! "membership only" pointer sets use `FxHashSet<KunaNodeId>` keyed by raw id
//! (never iterated in an output-affecting way). Every
//! container that the C++ *iterates* is keyed by the ordered [`KunaNodeKey`]
//! `(addr, ident)`, exactly matching `KunaNodeOrder` (ADR 0002).
//!
//! Integer semantics follow ADR 0003 (`uintb -> u64`, `uint4 -> u32`,
//! `int4 -> i32`); the one place the C++ relies on wrapping — the `_sort_edge`
//! address-sum key, which detects 2^64 carry — is transcribed with [`Wrap`].
//!
//! ## STUB(W7): the region payload
//!
//! `KunaRegionNode` in C++ carries a `KunaGraphRegion *region` (the collapsed
//! region payload, defined in `kuna_regionid.hh`).  `kuna_regionid` is not yet
//! ported, so [`KunaRegionNode::region`] is an opaque [`RegionPayloadId`]
//! placeholder; the graph substrate never dereferences it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::kuna_fasthash::{FxHashMap, FxHashSet};

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4, uintb, Wrap};

use crate::context::BlockId;

/// Opaque handle to a collapsed region payload (C++ `KunaGraphRegion *`).
///
/// STUB(W7): `kuna_regionid`'s `KunaGraphRegion` is not yet ported; the graph
/// substrate only stores and copies this handle, never dereferences it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RegionPayloadId(pub u32);

/// What a [`KunaRegionNode`] is (C++ `KunaRegionNode::node_kind`).
///
/// Mirrors angr's `TNode = Block | MultiNode | GraphRegion` (+ the dummy end
/// node fabricated by acyclic-region identification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// Leaf: one basic block (real `FlowBlock` or synthetic test node).
    Block,
    /// Merged single-out -> single-in chain (angr `MultiNode`).
    Multi,
    /// Wrapper for a collapsed `KunaGraphRegion`.
    Region,
    /// Dummy end node (angr `Block(-1,-1)`).
    Dummy,
}

/// (kuna) A node handle in the region-identification working graph
/// (C++ `KunaRegionNode`).
///
/// One concrete struct with a kind tag instead of a class hierarchy; all
/// instances are owned by a [`KunaNodePool`] and live until it is dropped.
#[derive(Debug, Clone)]
pub struct KunaRegionNode {
    /// What this node is (C++ `node_kind kind`).
    kind: NodeKind,
    /// Sort address (block start / first chain member / region head)
    /// (C++ `uintb addr`).
    addr: uintb,
    /// Creation index: deterministic tiebreaker for equal addresses
    /// (C++ `uint4 ident`).
    ident: uint4,
    /// `k_block`: the wrapped CFG block (`None` for synthetic test nodes)
    /// (C++ `const FlowBlock *block`).
    block: Option<BlockId>,
    /// `k_multi`: member nodes in execution order (C++ `vector<...> chain`).
    chain: Vec<KunaNodeId>,
    /// `k_region`: the collapsed region payload (C++ `KunaGraphRegion *region`).
    region: Option<RegionPayloadId>,
    /// `k_block`: does the wrapped block end with `CPUI_BRANCHIND`/`CPUI_CBRANCH`?
    ///
    /// STUB(W7): the C++ `endsWithBranchindOrCbranch` reaches
    /// `FlowBlock::lastOp()->code()` live; the basic-block CFG never mutates
    /// during region identification, so the block-graph adapter
    /// ([`crate::kuna_regionid::KunaRegionIdentifier::build_from_block_graph`])
    /// precomputes the predicate once per real block and parks it here.  Always
    /// `false` for synthetic test nodes (no block); for `k_multi`/`k_region`
    /// wrappers the predicate consults the last chain member's flag, not this.
    branchy: bool,
}

impl KunaRegionNode {
    /// Construct a node (C++ `KunaRegionNode(node_kind,uintb,uint4)`).
    pub fn new(kind: NodeKind, addr: uintb, ident: uint4) -> KunaRegionNode {
        KunaRegionNode {
            kind,
            addr,
            ident,
            block: None,
            chain: Vec::new(),
            region: None,
            branchy: false,
        }
    }

    /// Get the node kind (C++ `getKind`).
    pub fn get_kind(&self) -> NodeKind {
        self.kind
    }
    /// Get the sort address (C++ `getAddr`).
    pub fn get_addr(&self) -> uintb {
        self.addr
    }
    /// Get the creation index (C++ `getIdent`).
    pub fn get_ident(&self) -> uint4 {
        self.ident
    }
    /// `k_block`: wrapped block (may be `None`) (C++ `getBlock`).
    pub fn get_block(&self) -> Option<BlockId> {
        self.block
    }
    /// Set the wrapped block (C++ pool fills `block` after construction).
    pub fn set_block(&mut self, block: BlockId) {
        self.block = Some(block);
    }
    /// `k_block`: does the wrapped block end with `CPUI_BRANCHIND`/`CPUI_CBRANCH`?
    /// (STUB(W7) precomputed predicate, see [`KunaRegionNode::branchy`]).
    pub fn ends_with_branchind_or_cbranch(&self) -> bool {
        self.branchy
    }
    /// Record the `endsWithBranchindOrCbranch` predicate for a real block (the
    /// block-graph adapter sets this once per leaf block).
    pub fn set_branchy(&mut self, branchy: bool) {
        self.branchy = branchy;
    }
    /// `k_multi`: members (C++ `getChain`).
    pub fn get_chain(&self) -> &[KunaNodeId] {
        &self.chain
    }
    /// Set the member chain (C++ pool fills `chain` after construction).
    pub fn set_chain(&mut self, chain: Vec<KunaNodeId>) {
        self.chain = chain;
    }
    /// `k_region`: payload (C++ `getRegion`).
    pub fn get_region(&self) -> Option<RegionPayloadId> {
        self.region
    }
    /// Set the region payload (C++ pool fills `region` after construction).
    pub fn set_region(&mut self, region: RegionPayloadId) {
        self.region = Some(region);
    }
    /// Is this a collapsed region? (C++ `isRegion`).
    pub fn is_region(&self) -> bool {
        self.kind == NodeKind::Region
    }
    /// Is this a merged chain? (C++ `isMulti`).
    pub fn is_multi(&self) -> bool {
        self.kind == NodeKind::Multi
    }
    /// Is this the dummy end node? (C++ `isDummy`).
    pub fn is_dummy(&self) -> bool {
        self.kind == NodeKind::Dummy
    }
}

/// Arena id of a [`KunaRegionNode`] (replaces the C++ `KunaRegionNode *`).
///
/// Identity is id equality; ordering for *iterated* containers goes through
/// [`KunaNodeKey`], never through the raw id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KunaNodeId(pub u32);

/// (kuna) The global deterministic strict weak order over region nodes
/// (C++ `KunaNodeOrder`): compare `(addr, ident)` lexicographically.
///
/// In Rust the comparator lives in the ordered **key** [`KunaNodeKey`]; every
/// `BTreeMap`/`BTreeSet`/sort that the C++ keys on `KunaNodeOrder` is keyed on
/// this struct so iteration order matches exactly.  `ident` is a unique
/// creation index, so `(addr, ident)` never collides in practice — the same as
/// the C++ `set<KunaRegionNode *,KunaNodeOrder>`, where two nodes with equal
/// `(addr,ident)` would be indistinguishable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KunaNodeKey {
    /// C++ `KunaNodeOrder` primary key.
    pub addr: uintb,
    /// C++ `KunaNodeOrder` tiebreaker.
    pub ident: uint4,
    /// Arena id, never compared (it sits after `(addr,ident)` only as a
    /// total-order safety net; equal `(addr,ident)` never occurs).  Kept last
    /// so it cannot perturb the `KunaNodeOrder` semantics.
    pub id: KunaNodeId,
}

/// The owning pool for [`KunaRegionNode`] handles (C++: the
/// `KunaRegionIdentifier`'s node pool).
///
/// The graph and algorithms reference nodes by [`KunaNodeId`]; this pool maps
/// id -> node and supplies the `(addr, ident)` an id sorts by.
#[derive(Debug, Clone, Default)]
pub struct KunaNodePool {
    nodes: Vec<KunaRegionNode>,
}

impl KunaNodePool {
    /// An empty pool.
    pub fn new() -> KunaNodePool {
        KunaNodePool { nodes: Vec::new() }
    }

    /// Allocate a node, returning its id (C++ `new KunaRegionNode(...)`).
    pub fn alloc(&mut self, node: KunaRegionNode) -> KunaNodeId {
        let id = KunaNodeId(self.nodes.len() as u32);
        self.nodes.push(node);
        id
    }

    /// Allocate a fresh node from `(kind, addr, ident)`.
    pub fn make(&mut self, kind: NodeKind, addr: uintb, ident: uint4) -> KunaNodeId {
        self.alloc(KunaRegionNode::new(kind, addr, ident))
    }

    /// Borrow a node.
    pub fn get(&self, id: KunaNodeId) -> &KunaRegionNode {
        &self.nodes[id.0 as usize]
    }

    /// Borrow a node mutably.
    pub fn get_mut(&mut self, id: KunaNodeId) -> &mut KunaRegionNode {
        &mut self.nodes[id.0 as usize]
    }

    /// The ordered key for `id` (mirrors `KunaNodeOrder` on the node).
    pub fn key(&self, id: KunaNodeId) -> KunaNodeKey {
        let n = self.get(id);
        KunaNodeKey { addr: n.addr, ident: n.ident, id }
    }
}

/// Deterministically iterable node set (C++ `KunaNodeSet =
/// set<KunaRegionNode *,KunaNodeOrder>`): a `BTreeSet` keyed by [`KunaNodeKey`].
pub type KunaNodeSet = BTreeSet<KunaNodeKey>;

/// Adjacency record for one node (C++ `KunaRegionGraph::Adjacency`).
#[derive(Debug, Clone)]
struct Adjacency {
    key: KunaNodeKey,
    /// In-neighbors in edge insertion order (C++ `preds`).
    preds: smallvec::SmallVec<[KunaNodeId; 2]>,
    /// Out-neighbors in edge insertion order (C++ `succs`).
    succs: smallvec::SmallVec<[KunaNodeId; 2]>,
}

/// (kuna) A mutable directed graph over [`KunaNodeId`] handles
/// (C++ `KunaRegionGraph`).
///
/// `networkx.DiGraph` analog: nodes carry insertion-ordered predecessor and
/// successor lists (mirroring networkx adjacency-dict insertion order), edges
/// are deduplicated on insert, self-loops are supported, and whole-graph node
/// iteration is in `KunaNodeOrder` (the `BTreeSet` over [`KunaNodeKey`]).  The
/// `Clone` impl performs a full structural copy (the node handles themselves
/// are shared via the pool, never owned by the graph).
///
/// Neighbor queries use the arena id directly. Only `order` drives traversal.
#[derive(Debug, Clone, Default)]
pub struct KunaRegionGraph {
    order: KunaNodeSet,
    nodes: FxHashMap<KunaNodeId, Adjacency>,
}

impl KunaRegionGraph {
    /// An empty graph.
    pub fn new() -> KunaRegionGraph {
        Self::default()
    }

    /// Is the node in the graph? (C++ `containsNode`).
    pub fn contains_node(&self, n: KunaNodeId) -> bool {
        self.nodes.contains_key(&n)
    }

    /// Add a node by its stable pool key (C++ `addNode`, idempotent).
    pub fn add_node_keyed(&mut self, key: KunaNodeKey) {
        self.adjacency(key);
    }

    /// Add a node by id, consulting the pool for its key (convenience).
    pub fn add_node(&mut self, pool: &KunaNodePool, n: KunaNodeId) {
        self.add_node_keyed(pool.key(n));
    }

    /// Remove node and all incident edges (C++ `removeNode`).
    pub fn remove_node(&mut self, n: KunaNodeId) {
        let Some(adj) = self.nodes.remove(&n) else { return };
        self.order.remove(&adj.key);
        // A self-edge disappeared with the adjacency record.
        for p in adj.preds {
            if p != n {
                self.nodes.get_mut(&p).unwrap().succs.retain(|s| *s != n);
            }
        }
        for s in adj.succs {
            if s != n {
                self.nodes.get_mut(&s).unwrap().preds.retain(|p| *p != n);
            }
        }
    }

    /// Does edge a->b exist? (C++ `hasEdge`).
    pub fn has_edge(&self, a: KunaNodeId, b: KunaNodeId) -> bool {
        self.nodes.get(&a).is_some_and(|adj| adj.succs.contains(&b))
    }

    /// Add edge (idempotent, auto-adds endpoints) (C++ `addEdge`).
    pub fn add_edge(&mut self, pool: &KunaNodePool, a: KunaNodeId, b: KunaNodeId) {
        let succs = &mut self.adjacency(pool.key(a)).succs;
        if succs.contains(&b) {
            return;
        }
        succs.push(b);
        self.adjacency(pool.key(b)).preds.push(a);
    }

    fn adjacency(&mut self, key: KunaNodeKey) -> &mut Adjacency {
        self.nodes.entry(key.id).or_insert_with(|| {
            self.order.insert(key);
            Adjacency { key, preds: Default::default(), succs: Default::default() }
        })
    }

    /// Remove edge if present (C++ `removeEdge`).
    pub fn remove_edge(&mut self, a: KunaNodeId, b: KunaNodeId) {
        if let Some(adj) = self.nodes.get_mut(&a) {
            adj.succs.retain(|s| *s != b);
        }
        if let Some(adj) = self.nodes.get_mut(&b) {
            adj.preds.retain(|p| *p != a);
        }
    }

    /// In-degree (C++ `sizeIn`).
    pub fn size_in(&self, n: KunaNodeId) -> KunaResult<int4> {
        let adj = self.nodes.get(&n)
            .ok_or_else(|| KunaError::lowlevel("kuna regiongraph: sizeIn of node not in graph"))?;
        Ok(adj.preds.len() as int4)
    }

    /// Out-degree (C++ `sizeOut`).
    pub fn size_out(&self, n: KunaNodeId) -> KunaResult<int4> {
        let adj = self.nodes.get(&n)
            .ok_or_else(|| KunaError::lowlevel("kuna regiongraph: sizeOut of node not in graph"))?;
        Ok(adj.succs.len() as int4)
    }

    /// In-neighbors in insertion order (C++ `getPreds`).
    pub fn get_preds(&self, n: KunaNodeId) -> KunaResult<&[KunaNodeId]> {
        let adj = self.nodes.get(&n)
            .ok_or_else(|| KunaError::lowlevel("kuna regiongraph: getPreds of node not in graph"))?;
        Ok(&adj.preds)
    }

    /// Out-neighbors in insertion order (C++ `getSuccs`).
    pub fn get_succs(&self, n: KunaNodeId) -> KunaResult<&[KunaNodeId]> {
        let adj = self.nodes.get(&n)
            .ok_or_else(|| KunaError::lowlevel("kuna regiongraph: getSuccs of node not in graph"))?;
        Ok(&adj.succs)
    }

    /// Out-neighbors in `KunaNodeOrder` (C++ `getSortedSuccs`).
    pub fn get_sorted_succs(&self, pool: &KunaNodePool, n: KunaNodeId) -> KunaResult<Vec<KunaNodeId>> {
        let mut res = self.get_succs(n)?.to_vec();
        res.sort_by(|&a, &b| pool.key(a).cmp(&pool.key(b)));
        Ok(res)
    }

    /// Fill reusable scratch with out-neighbors in `KunaNodeOrder`.
    fn get_sorted_succs_into(
        &self,
        pool: &KunaNodePool,
        n: KunaNodeId,
        res: &mut Vec<KunaNodeId>,
    ) -> KunaResult<()> {
        res.clear();
        res.extend_from_slice(self.get_succs(n)?);
        res.sort_by(|&a, &b| pool.key(a).cmp(&pool.key(b)));
        Ok(())
    }

    /// Snapshot in-edges (C++ `inEdges`).
    pub fn in_edges(&self, n: KunaNodeId, res: &mut Vec<(KunaNodeId, KunaNodeId)>) -> KunaResult<()> {
        for &p in self.get_preds(n)? {
            res.push((p, n));
        }
        Ok(())
    }

    /// Snapshot out-edges (C++ `outEdges`).
    pub fn out_edges(&self, n: KunaNodeId, res: &mut Vec<(KunaNodeId, KunaNodeId)>) -> KunaResult<()> {
        for &s in self.get_succs(n)? {
            res.push((n, s));
        }
        Ok(())
    }

    /// Snapshot all edges (node-major deterministic order) (C++ `allEdges`).
    pub fn all_edges(&self, res: &mut Vec<(KunaNodeId, KunaNodeId)>) {
        for (key, adj) in self.iter_adj() {
            for &s in adj.succs.iter() {
                res.push((key.id, s));
            }
        }
    }

    /// Snapshot all nodes in `KunaNodeOrder` (C++ `getNodes`).
    pub fn get_nodes(&self, res: &mut Vec<KunaNodeId>) {
        for key in self.order.iter() {
            res.push(key.id);
        }
    }

    /// Build induced subgraph copy (C++ `induced`).
    pub fn induced(&self, pool: &KunaNodePool, keep: &KunaNodeSet, res: &mut KunaRegionGraph) {
        for key in keep.iter() {
            if !self.contains_node(key.id) {
                continue;
            }
            res.add_node_keyed(*key);
        }
        for key in keep.iter() {
            if !self.contains_node(key.id) {
                continue;
            }
            for &s in &self.nodes[&key.id].succs {
                if keep.contains(&pool.key(s)) {
                    res.add_edge(pool, key.id, s);
                }
            }
        }
    }

    /// Build edge-reversed copy, same node set (C++ `buildReversed`).
    pub fn build_reversed(&self, pool: &KunaNodePool, res: &mut KunaRegionGraph) {
        for key in self.order.iter() {
            res.add_node_keyed(*key);
        }
        for (key, adj) in self.iter_adj() {
            for &s in &adj.succs {
                res.add_edge(pool, s, key.id);
            }
        }
    }

    /// Begin deterministic node iteration (C++ `beginNode`/`endNode`): the
    /// keys are in `KunaNodeOrder`.
    pub fn node_keys(&self) -> impl Iterator<Item = &KunaNodeKey> {
        self.order.iter()
    }

    /// Iterate nodes with their adjacency in `KunaNodeOrder`.
    fn iter_adj(&self) -> impl Iterator<Item = (&KunaNodeKey, &Adjacency)> {
        self.order.iter().map(|key| (key, &self.nodes[&key.id]))
    }

    /// Number of nodes (C++ `numNodes`).
    pub fn num_nodes(&self) -> int4 {
        self.nodes.len() as int4
    }

    /// Number of edges (C++ `numEdges`).
    pub fn num_edges(&self) -> int4 {
        let mut count = 0;
        for adj in self.nodes.values() {
            count += adj.succs.len() as int4;
        }
        count
    }

    /// Remove all nodes and edges (C++ `clear`).
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.order.clear();
    }
}

//
// DFS utilities
//

/// (kuna) Find back edges via iterative DFS (port of angr `dfs_back_edges`).
///
/// Children are visited in `KunaNodeOrder`.  Each `(source,target)` pair where
/// `target` is on the current DFS stack-path is reported, in discovery order.
/// Appends to `res`.
pub fn kuna_dfs_back_edges(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    start: KunaNodeId,
    res: &mut Vec<(KunaNodeId, KunaNodeId)>,
) -> KunaResult<()> {
    if !g.contains_node(start) {
        return Ok(());
    }
    // Membership only, never iterated (C++ `set<const KunaRegionNode *>`).
    let mut visited: FxHashSet<KunaNodeId> = FxHashSet::default();
    let mut finished: FxHashSet<KunaNodeId> = FxHashSet::default();
    struct Frame {
        node: KunaNodeId,
        children: Vec<KunaNodeId>,
        cursor: int4,
    }
    let mut stack: Vec<Frame> = Vec::new();
    stack.push(Frame { node: start, children: g.get_sorted_succs(pool, start)?, cursor: 0 });
    while !stack.is_empty() {
        // C++ takes `frame = stack.back()` by reference, then may push (which
        // invalidates it); we re-borrow per branch to mirror that safely.
        let node = stack.last().unwrap().node;
        visited.insert(node);
        let (cursor, children_len) = {
            let frame = stack.last().unwrap();
            (frame.cursor, frame.children.len() as int4)
        };
        if cursor < children_len {
            let child = stack.last().unwrap().children[cursor as usize];
            stack.last_mut().unwrap().cursor += 1;
            if visited.contains(&child) {
                if !finished.contains(&child) {
                    res.push((node, child)); // Back edge
                }
            } else if !finished.contains(&child) {
                // NOTE: push invalidates the C++ `frame`; nothing below uses it.
                let children = g.get_sorted_succs(pool, child)?;
                stack.push(Frame { node: child, children, cursor: 0 });
            }
        } else {
            finished.insert(node);
            stack.pop();
        }
    }
    Ok(())
}

/// (kuna) Deterministic DFS post-order from a source node (port of
/// `GraphUtils.dfs_postorder_nodes_deterministic`).
///
/// Explicit `(node, preVisit)` stack; successors are pushed in ascending
/// `KunaNodeOrder` so the largest-addressed successor is explored first (matches
/// angr exactly).  Appends to `res`.
pub fn kuna_dfs_postorder_deterministic(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    source: KunaNodeId,
    res: &mut Vec<KunaNodeId>,
) -> KunaResult<()> {
    let mut visited: FxHashSet<KunaNodeId> = FxHashSet::default(); // Membership only
    let mut stack: Vec<(KunaNodeId, bool)> = Vec::new(); // (node, isPreVisit)
    let mut successors = Vec::new();
    stack.push((source, true));
    while let Some(entry) = stack.pop() {
        if entry.1 && !visited.contains(&entry.0) {
            visited.insert(entry.0);
            stack.push((entry.0, false));
            g.get_sorted_succs_into(pool, entry.0, &mut successors)?;
            // Pushed in ascending order so the LARGEST successor pops first.
            for &successor in &successors {
                if !visited.contains(&successor) {
                    stack.push((successor, true));
                }
            }
        } else if !entry.1 {
            res.push(entry.0);
        }
    }
    Ok(())
}

//
// Quasi-topological sort
//

/// Pick the last minimum in address order. One breadth-first walk from
/// each candidate supplies its distances to all the others.
fn closest_entry(g: &KunaRegionGraph, entries: &[KunaNodeId]) -> KunaResult<KunaNodeId> {
    let targets: FxHashSet<_> = entries.iter().copied().collect();
    let mut seen = FxHashSet::default();
    let mut queue = Vec::new();
    let mut best = entries[0];
    let mut minimum = int4::MAX;
    for &entry in entries {
        seen.clear();
        queue.clear();
        seen.insert(entry);
        queue.push((entry, 0));
        let mut total: int4 = 0;
        let mut remaining = targets.len() - 1;
        let mut pos = 0;
        while remaining != 0 {
            let Some(&(cur, distance)) = queue.get(pos) else {
                return Err(KunaError::lowlevel(
                    "kuna regiongraph: SCC members not mutually reachable",
                ));
            };
            pos += 1;
            for &next in g.get_succs(cur)? {
                if !seen.insert(next) {
                    continue;
                }
                if targets.contains(&next) {
                    total += distance + 1;
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
                queue.push((next, distance + 1));
            }
        }
        if total <= minimum {
            minimum = total;
            best = entry;
        }
    }
    Ok(best)
}

/// Edge sort key: `src.addr + dst.addr` (port of `GraphUtils._sort_edge` /
/// the C++ `KunaEdgeSum`).
///
/// Python's sum is arbitrary precision; compare `(carry, low64)`
/// lexicographically so address sums straddling 2^64 still order exactly as in
/// angr.  Returns `Ordering` for `a` vs `b`.
fn kuna_edge_sum_cmp(
    pool: &KunaNodePool,
    a: (KunaNodeId, KunaNodeId),
    b: (KunaNodeId, KunaNodeId),
) -> std::cmp::Ordering {
    let a0 = pool.get(a.0).get_addr();
    let a1 = pool.get(a.1).get_addr();
    let b0 = pool.get(b.0).get_addr();
    let b1 = pool.get(b.1).get_addr();
    let suma = a0.wadd(a1);
    let carrya = suma < a0;
    let sumb = b0.wadd(b1);
    let carryb = sumb < b0;
    // If the carries differ, carryb decides the order (true => a < b).
    if carrya != carryb {
        return if carryb { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
    }
    suma.cmp(&sumb)
}

/// (kuna) Quasi-topological sort of all nodes (port of
/// `GraphUtils.quasi_topological_sort_nodes`, the `nodes=None`/`loop_heads=None`
/// form RegionIdentifier uses).
///
/// Collapse non-trivial SCCs to placeholders, topologically sort the
/// condensation, and expand each SCC after picking its loop head
/// (`_append_scc`), including the panic mode that aggressively strips back edges
/// from huge dense SCCs.  Appends the ordered nodes to `res`.
pub fn kuna_quasi_topo_sort(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    res: &mut Vec<KunaNodeId>,
) -> KunaResult<()> {
    let num_nodes = g.num_nodes();
    if num_nodes == 0 {
        return Ok(());
    }
    if num_nodes == 1 {
        res.push(g.node_keys().next().unwrap().id);
        return Ok(());
    }
    expand_order(pool, Cow::Borrowed(g), res)
}

/// Only earlier components need their parent's graph to stay live for
/// siblings. After the last SCC, any remaining nodes can be emitted on
/// the way out without retaining the graph or the condensation tables.
fn expand_order(
    pool: &KunaNodePool,
    mut graph: Cow<'_, KunaRegionGraph>,
    res: &mut Vec<KunaNodeId>,
) -> KunaResult<()> {
    let mut suffix = Vec::new();
    'level: loop {
        let nodes: Vec<_> = graph.node_keys().map(|key| key.id).collect();
        let (postorder, members) = condensation_order(pool, &graph, &nodes)?;
        let mut remaining = members.len();
        if remaining == 0 {
            res.extend(postorder.into_iter().rev().map(|i| nodes[i]));
            res.extend(suffix.into_iter().rev());
            return Ok(());
        }
        for (pos, &id) in postorder.iter().enumerate().rev() {
            if id < nodes.len() {
                res.push(nodes[id]);
                continue;
            }

            let component = &members[id - nodes.len()];
            remaining -= 1;
            if remaining != 0 {
                let inner = kuna_append_scc(pool, &graph, res, &nodes, component)?;
                expand_order(pool, Cow::Owned(inner), res)?;
                continue;
            }

            suffix.extend(postorder[..pos].iter().map(|&i| nodes[i]));
            match &mut graph {
                Cow::Owned(g) if members.len() == 1 && component.len() > nodes.len() / 2 => {
                    // All real nodes in this condensation are outside its sole SCC.
                    // Removing them preserves the order of the surviving edges.
                    let fringe: FxHashSet<_> = postorder
                        .iter()
                        .filter(|&&i| i < nodes.len())
                        .map(|&i| nodes[i])
                        .collect();
                    let head = scc_entry(pool, g, res, |n| !fringe.contains(&n))?;
                    for n in fringe {
                        g.remove_node(n);
                    }
                    let head = head.unwrap_or_else(|| g.order.first().unwrap().id);
                    open_component(pool, g, head)?;
                }
                _ => graph = Cow::Owned(kuna_append_scc(pool, &graph, res, &nodes, component)?),
            }
            continue 'level;
        }
        unreachable!("the final component continues with its subgraph");
    }
}

type Successors = smallvec::SmallVec<[usize; 2]>;

/// Iterative Tarjan in node order. Singletons keep their node id in the DAG.
fn nontrivial_sccs(succs: &[Successors]) -> Vec<Vec<usize>> {
    let mut index = vec![usize::MAX; succs.len()];
    let mut low = vec![0; succs.len()];
    let mut on_stack = vec![false; succs.len()];
    let mut active = Vec::new();
    let mut frames = Vec::new();
    let mut components = Vec::new();
    let mut counter = 0;

    for root in 0..succs.len() {
        if index[root] != usize::MAX {
            continue;
        }
        frames.push((root, 0));
        while let Some((v, next)) = frames.last_mut() {
            let v = *v;
            if *next == 0 {
                index[v] = counter;
                low[v] = counter;
                counter += 1;
                active.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = succs[v].get(*next) {
                *next += 1;
                if index[w] == usize::MAX {
                    frames.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                on_stack[v] = false;
                if active.last() == Some(&v) {
                    active.pop();
                    continue;
                }
                let mut members = Vec::new();
                loop {
                    let w = active.pop().unwrap();
                    members.push(w);
                    if w == v {
                        break;
                    }
                    on_stack[w] = false;
                }
                components.push(members);
            }
        }
    }
    components
}

/// Real nodes use their dense node index. Placeholders follow them and
/// sort after real nodes at the same address.
fn condensation_order(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    nodes: &[KunaNodeId],
) -> KunaResult<(Vec<usize>, Vec<Vec<usize>>)> {
    let n = nodes.len();
    let index: FxHashMap<_, _> = nodes.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut succs: Vec<Successors> = g
        .iter_adj()
        .map(|(_, adj)| adj.succs.iter().map(|id| index[id]).collect())
        .collect();
    // A graph whose edges only lead forward in node order has no nontrivial SCC.
    let forward = succs.iter().enumerate().all(|(src, outgoing)| outgoing.iter().all(|&dst| src <= dst));
    let mut members = if forward {
        Vec::new()
    } else {
        nontrivial_sccs(&succs)
    };
    let mut keys: Vec<_> = nodes
        .iter()
        .map(|&id| {
            let node = pool.get(id);
            (node.get_addr(), false, node.get_ident())
        })
        .collect();
    let tied = keys.windows(2).any(|w| w[0] == w[1]);
    if tied {
        // Preserve GraphUtils placeholder order for otherwise equal heads.
        members.sort_by_cached_key(|scc| (scc.len(), scc.iter().map(|&i| keys[i]).min().unwrap()));
    }
    let mut component: Vec<_> = (0..n).collect();
    for scc in &members {
        let id = keys.len();
        for &i in scc {
            component[i] = id;
        }
        let (addr, _, ident) = scc.iter().map(|&i| keys[i]).min().unwrap();
        keys.push((addr, true, ident));
        succs.push(Successors::new());
    }

    let mut has_input = vec![false; keys.len()];
    if tied {
        // Identifiers are unique in the decompiler. For synthetic graphs with
        // equal keys, stable DFS sorting preserves the first edge in sum order.
        let mut edges = Vec::new();
        g.all_edges(&mut edges);
        edges.sort_by(|&a, &b| kuna_edge_sum_cmp(pool, a, b));
        succs.iter_mut().for_each(Successors::clear);
        let mut seen = FxHashSet::default();
        for (src, dst) in edges {
            let (a, b) = (component[index[&src]], component[index[&dst]]);
            if a != b && seen.insert((a, b)) {
                succs[a].push(b);
                has_input[b] = true;
            }
        }
    } else if members.is_empty() {
        // Self-edges do not contribute to the head set. DFS skips
        // them because it marks each node visited before its children.
        for (src, outgoing) in succs.iter().enumerate() {
            for &dst in outgoing {
                if src != dst {
                    has_input[dst] = true;
                }
            }
        }
    } else {
        // Unique DFS keys make the preliminary global edge sort redundant.
        for i in 0..n {
            let a = component[i];
            succs[i].retain(|dst| {
                *dst = component[*dst];
                if a == *dst {
                    return false;
                }
                has_input[*dst] = true;
                true
            });
            if a != i {
                let outgoing = std::mem::take(&mut succs[i]);
                succs[a].extend(outgoing);
            }
        }
    }

    // Push all heads as children of an implicit virtual root, largest visited first.
    let mut stack: Vec<_> = (0..keys.len())
        .filter(|&i| (i >= n || component[i] == i) && !has_input[i])
        .map(|i| (i, true))
        .collect();
    if stack.is_empty() {
        return Err(KunaError::lowlevel("kuna regiongraph: collapsed graph has no head"));
    }
    stack.sort_by_key(|&(i, _)| keys[i]);
    let mut visited = vec![false; keys.len()];
    let mut postorder = Vec::with_capacity(n);
    while let Some((v, enter)) = stack.pop() {
        if !enter {
            postorder.push(v);
        } else if !visited[v] {
            visited[v] = true;
            stack.push((v, false));
            let children = &mut succs[v];
            children.sort_by_key(|&i| keys[i]);
            children.dedup();
            for &child in children.iter() {
                if !visited[child] {
                    stack.push((child, true));
                }
            }
        }
    }
    Ok((postorder, members))
}

/// Prepare one SCC for expansion into the ordered list (port of `GraphUtils._append_scc`).
///
/// `loop_head_candidates` is always `None` at RegionIdentifier's call sites, so
/// that parameter is dropped.
fn kuna_append_scc(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    ordered: &[KunaNodeId],
    nodes: &[KunaNodeId],
    component: &[usize],
) -> KunaResult<KunaRegionGraph> {
    let scc: KunaNodeSet = component.iter().map(|&i| pool.key(nodes[i])).collect();
    let loop_head = scc_entry(pool, g, ordered, |n| scc.contains(&pool.key(n)))?
        .unwrap_or_else(|| scc.first().unwrap().id);
    let mut subgraph = KunaRegionGraph::new();
    g.induced(pool, &scc, &mut subgraph);
    open_component(pool, &mut subgraph, loop_head)?;
    Ok(subgraph)
}

/// The most recently emitted parent with a successor in this SCC
/// determines its entry. In the absence of one use the minimum node key.
fn scc_entry(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    ordered: &[KunaNodeId],
    contains: impl Fn(KunaNodeId) -> bool,
) -> KunaResult<Option<KunaNodeId>> {
    for &parent in ordered.iter().rev() {
        // add_edge already ensures that the successors are unique.
        let mut entries = smallvec::SmallVec::<[KunaNodeId; 2]>::new();
        for &next in g.get_succs(parent)? {
            if contains(next) {
                entries.push(next);
            }
        }
        match entries.len() {
            0 => continue,
            1 => return Ok(Some(entries[0])),
            _ => {
                // The last entry in address order wins a distance tie.
                entries.sort_by_key(|&n| pool.key(n));
                return closest_entry(g, &entries).map(Some);
            }
        }
    }
    Ok(None)
}

fn open_component(
    pool: &KunaNodePool,
    subgraph: &mut KunaRegionGraph,
    loop_head: KunaNodeId,
) -> KunaResult<()> {
    {
        let mut head_in: Vec<(KunaNodeId, KunaNodeId)> = Vec::new();
        subgraph.in_edges(loop_head, &mut head_in)?;
        for (a, b) in head_in {
            subgraph.remove_edge(a, b);
        }
    }

    // Panic mode: huge dense SCCs converge too slowly one-node-at-a-time.
    const PANIC_THRESHOLD: int4 = 3000;
    if subgraph.num_nodes() <= PANIC_THRESHOLD {
        return Ok(());
    }
    let limit = (subgraph.num_nodes() as f64) * 1.4;
    let mut edges = subgraph.num_edges();
    if (edges as f64) > limit {
        let mut back_edges = Vec::new();
        kuna_dfs_back_edges(pool, subgraph, loop_head, &mut back_edges)?;
        back_edges.sort_by(|&a, &b| kuna_edge_sum_cmp(pool, a, b));
        // DFS visits each source once and the graph has no duplicate edges.
        for (a, b) in back_edges {
            subgraph.remove_edge(a, b);
            edges -= 1;
            if (edges as f64) <= limit {
                break;
            }
        }
    }

    Ok(())
}

//
// subgraph_between_nodes
//

/// The checks shared by [`kuna_subgraph_between_nodes`] and
/// [`kuna_slice_visits`]: `source` and every frontier node are in `g`.
fn check_slice_ends(g: &KunaRegionGraph, source: KunaNodeId, frontier: &KunaNodeSet) -> KunaResult<()> {
    if !g.contains_node(source) {
        return Err(KunaError::lowlevel("kuna regiongraph: slice source not in graph"));
    }
    for fk in frontier.iter() {
        if !g.contains_node(fk.id) {
            return Err(KunaError::lowlevel("kuna regiongraph: slice frontier node not in graph"));
        }
    }
    Ok(())
}

/// The nodes that still reach `frontier` once the edges into `source` are cut:
/// one reverse BFS from the frontier set (replaces angr's per-successor
/// `networkx.has_path` probes; equivalent since the cut graph is not mutated).
fn reaching_frontier(
    g: &KunaRegionGraph,
    source: KunaNodeId,
    frontier: &KunaNodeSet,
) -> KunaResult<FxHashSet<KunaNodeId>> {
    let mut can_reach: FxHashSet<KunaNodeId> = FxHashSet::default(); // Membership only
    let mut queue: Vec<KunaNodeId> = Vec::new();
    for fk in frontier.iter() {
        if can_reach.insert(fk.id) {
            queue.push(fk.id);
        }
    }
    let mut pos = 0;
    while pos < queue.len() {
        let cur = queue[pos];
        pos += 1;
        if cur == source {
            continue;
        }
        for &p in g.get_preds(cur)? {
            if can_reach.insert(p) {
                queue.push(p);
            }
        }
    }
    Ok(can_reach)
}

/// (kuna) Slice of `g` from `source` up to (optionally including) `frontier`
/// (port of `subgraph_between_nodes`).
///
/// Cut edges into `source`, BFS forward keeping only paths that can still reach
/// the frontier, then iteratively prune dangling nodes. The cut is read off
/// `g` rather than made on a copy of it (angr copies the graph), so one slice
/// costs the nodes it walks, not the whole graph.
/// Returns `Err` if `source` or a frontier node is not in the graph (angr
/// raises `KeyError`).
pub fn kuna_subgraph_between_nodes(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    source: KunaNodeId,
    frontier: &KunaNodeSet,
    include_frontier: bool,
    res: &mut KunaRegionGraph,
) -> KunaResult<()> {
    check_slice_ends(g, source, frontier)?;
    let can_reach = reaching_frontier(g, source, frontier)?;

    // Forward FIFO BFS from source, adding edges to the slice.
    {
        let mut queue: Vec<KunaNodeId> = Vec::new();
        let mut traversed: FxHashSet<KunaNodeId> = FxHashSet::default(); // Membership only
        queue.push(source);
        let mut pos = 0;
        while pos < queue.len() {
            let node = queue[pos];
            pos += 1;
            if !traversed.insert(node) {
                continue;
            }
            for &succ in g.get_succs(node)? {
                if succ == source || res.has_edge(node, succ) {
                    continue;
                }
                res.add_edge(pool, node, succ);
                if traversed.contains(&succ) {
                    continue;
                }
                if frontier.contains(&pool.key(succ)) {
                    continue;
                }
                if can_reach.contains(&succ) {
                    queue.push(succ);
                }
            }
        }
    }

    // Iteratively prune dangling interior nodes.
    loop {
        let mut to_remove: Vec<KunaNodeId> = Vec::new();
        for (key, adj) in res.iter_adj() {
            let n = key.id;
            if n == source {
                continue;
            }
            if frontier.contains(key) {
                continue;
            }
            if adj.succs.is_empty() || adj.preds.is_empty() {
                to_remove.push(n);
            }
        }
        if to_remove.is_empty() {
            break;
        }
        for n in to_remove {
            res.remove_node(n);
        }
    }

    if !include_frontier {
        for fk in frontier.iter() {
            if res.contains_node(fk.id) {
                res.remove_node(fk.id);
            }
        }
    }
    Ok(())
}

/// (kuna) Whether the forward walk of [`kuna_subgraph_between_nodes`] from
/// `source` visits a node `hit` accepts, stopping at the first.
///
/// Every node that walk visits stays in the slice: `source` aside, it is
/// entered over an edge from a visited node, and it reaches the frontier, so
/// one of its successors is a frontier node or is visited too, and pruning
/// only removes nodes with no successors or no predecessors in the slice.
/// A `true` answer therefore says the slice, frontier included, holds such a
/// node, without building it. A `false` one says nothing about the frontier
/// nodes.
pub fn kuna_slice_visits(
    g: &KunaRegionGraph,
    pool: &KunaNodePool,
    source: KunaNodeId,
    frontier: &KunaNodeSet,
    mut hit: impl FnMut(KunaNodeId) -> bool,
) -> KunaResult<bool> {
    check_slice_ends(g, source, frontier)?;
    let can_reach = reaching_frontier(g, source, frontier)?;
    let mut queue: Vec<KunaNodeId> = vec![source];
    let mut traversed: FxHashSet<KunaNodeId> = FxHashSet::default(); // Membership only
    let mut pos = 0;
    while pos < queue.len() {
        let node = queue[pos];
        pos += 1;
        if !traversed.insert(node) {
            continue;
        }
        if hit(node) {
            return Ok(true);
        }
        for &succ in g.get_succs(node)? {
            if succ == source || traversed.contains(&succ) || frontier.contains(&pool.key(succ)) {
                continue;
            }
            if can_reach.contains(&succ) {
                queue.push(succ);
            }
        }
    }
    Ok(false)
}

//
// Dominators
//

/// (kuna) Immediate dominators of all nodes reachable from `start`
/// (`networkx.immediate_dominators` analog, Cooper-Harvey-Kennedy over a
/// deterministic reverse post-order).
///
/// Unreachable nodes are absent from `idom`; `idom[start] == start`.
pub fn kuna_immediate_dominators(
    pool: &KunaNodePool,
    g: &KunaRegionGraph,
    start: KunaNodeId,
    idom: &mut BTreeMap<KunaNodeId, KunaNodeId>,
) -> KunaResult<()> {
    // Cooper-Harvey-Kennedy over deterministic reverse postorder.
    let mut postorder: Vec<KunaNodeId> = Vec::new();
    kuna_dfs_postorder_deterministic(pool, g, start, &mut postorder)?;
    // Reachable nodes only: node ids come from an append-only pool, so indexing
    // scratch by raw id would scale with all historical nodes, not this graph.
    let mut po_index: FxHashMap<KunaNodeId, usize> =
        FxHashMap::with_capacity_and_hasher(postorder.len(), Default::default());
    for (i, &n) in postorder.iter().enumerate() {
        po_index.insert(n, i);
    }

    idom.insert(start, start);
    // Dense parent state follows the reachable postorder. Seed it from the
    // caller's map to preserve the existing behavior for pre-populated maps.
    let mut idom_by_index: Vec<Option<KunaNodeId>> = postorder
        .iter()
        .map(|node| idom.get(node).copied())
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for i in (0..postorder.len()).rev() {
            // Reverse postorder
            let b = postorder[i];
            if b == start {
                continue;
            }
            let mut new_idom: Option<usize> = None;
            for &pred in g.get_preds(b)? {
                let Some(&pred_index) = po_index.get(&pred) else {
                    continue; // Unreachable predecessor
                };
                if idom_by_index[pred_index].is_none() {
                    continue; // Not yet processed
                }
                if new_idom.is_none() {
                    new_idom = Some(pred_index);
                    continue;
                }
                // intersect(pred, new_idom)
                let mut f1 = pred_index;
                let mut f2 = new_idom.unwrap();
                while f1 != f2 {
                    while f1 < f2 {
                        let parent = idom_by_index[f1]
                            .expect("processed dominator node must have an immediate dominator");
                        f1 = *po_index
                            .get(&parent)
                            .expect("immediate dominator must be in the reachable postorder");
                    }
                    while f2 < f1 {
                        let parent = idom_by_index[f2]
                            .expect("processed dominator node must have an immediate dominator");
                        f2 = *po_index
                            .get(&parent)
                            .expect("immediate dominator must be in the reachable postorder");
                    }
                }
                new_idom = Some(f1);
            }
            if let Some(ni_index) = new_idom {
                let ni = postorder[ni_index];
                let prev = idom_by_index[i];
                if prev != Some(ni) {
                    idom_by_index[i] = Some(ni);
                    idom.insert(b, ni);
                    changed = true;
                }
            }
        }
    }
    Ok(())
}

/// (kuna) Does `dominator` dominate `node` under the idom map?
/// (port of `utils.graph.dominates`).
pub fn kuna_dominates(
    idom: &BTreeMap<KunaNodeId, KunaNodeId>,
    dominator: KunaNodeId,
    node: KunaNodeId,
) -> bool {
    let mut n: Option<KunaNodeId> = Some(node);
    while let Some(cur) = n {
        if cur == dominator {
            return true;
        }
        n = match idom.get(&cur) {
            Some(&d) if d != cur => Some(d),
            _ => None,
        };
    }
    false
}

//
// KunaIncrementalDominators
//

/// (kuna) Incrementally maintained (post-)dominators with dominance frontiers
/// (port of `angr.utils.doms.IncrementalDominators`).
///
/// Holds a borrowed graph by argument (the C++ keeps a live `const
/// KunaRegionGraph *`); the graph must only ever change by replacing a set of
/// nodes with a single new node ([`graph_updated`](Self::graph_updated)),
/// exactly as in angr.  Dominance frontiers are computed lazily on first
/// [`df`](Self::df) use and patched incrementally afterwards.
///
/// Because Rust forbids storing a borrow alongside the borrowed-as-argument
/// methods cleanly, the underlying graph and pool are passed to every method
/// that needs them (`init_*`, `graph_updated`, `verify`), exactly the data the
/// C++ reaches through its `graph` member.
pub struct KunaIncrementalDominators {
    /// Tree root (entry node; end node when post) (C++ `start`).
    start: KunaNodeId,
    /// True if computing post-dominators (C++ `post`).
    post: bool,
    /// node -> immediate (post-)dominator (C++ `doms`).
    doms: BTreeMap<KunaNodeId, KunaNodeId>,
    /// Has the dominance-frontier map been initialized? (C++ `dfsValid`).
    dfs_valid: bool,
    /// node -> dominance frontier (C++ `dfs`).
    dfs: BTreeMap<KunaNodeId, KunaNodeSet>,
    /// Has the inverted dominator tree been built? (C++ `invertedValid`).
    inverted_valid: bool,
    /// dominator -> dominatees (C++ `invertedDomTree`).
    inverted_dom_tree: BTreeMap<KunaNodeId, Vec<KunaNodeId>>,
}

impl KunaIncrementalDominators {
    /// Build over `graph` rooted at `start` (C++ constructor).
    pub fn new(
        pool: &KunaNodePool,
        graph: &KunaRegionGraph,
        start: KunaNodeId,
        is_post: bool,
    ) -> KunaResult<KunaIncrementalDominators> {
        let mut me = KunaIncrementalDominators {
            start,
            post: is_post,
            doms: BTreeMap::new(),
            dfs_valid: false,
            dfs: BTreeMap::new(),
            inverted_valid: false,
            inverted_dom_tree: BTreeMap::new(),
        };
        let doms = me.compute_doms(pool, graph)?;
        me.doms = doms;
        Ok(me)
    }

    /// Compute doms from scratch (C++ `initDoms`).
    fn compute_doms(
        &self,
        pool: &KunaNodePool,
        graph: &KunaRegionGraph,
    ) -> KunaResult<BTreeMap<KunaNodeId, KunaNodeId>> {
        let mut res: BTreeMap<KunaNodeId, KunaNodeId> = BTreeMap::new();
        if self.post {
            let mut rev = KunaRegionGraph::new();
            graph.build_reversed(pool, &mut rev);
            kuna_immediate_dominators(pool, &rev, self.start, &mut res)?;
        } else {
            kuna_immediate_dominators(pool, graph, self.start, &mut res)?;
        }
        res.insert(self.start, self.start);
        Ok(res)
    }

    /// Compute frontiers from scratch (C++ `initDfs`).
    ///
    /// Port of `IncrementalDominators.init_dfs`: walk every node with >= 2
    /// direction-predecessors, climbing the dom chain.
    fn compute_dfs(
        &self,
        pool: &KunaNodePool,
        graph: &KunaRegionGraph,
    ) -> KunaResult<BTreeMap<KunaNodeId, KunaNodeSet>> {
        let mut res: BTreeMap<KunaNodeId, KunaNodeSet> = BTreeMap::new();
        // Iterate doms in KunaNodeOrder (C++ map iteration is pointer order
        // there, but the output is order-insensitive: every (u,v) pair that
        // qualifies inserts u into res[v]; the set contents are identical
        // regardless of visit order).  We iterate by KunaNodeOrder for
        // determinism.
        let dom_keys: Vec<KunaNodeId> = self.doms_in_order(pool);
        for u in dom_keys {
            if !graph.contains_node(u) {
                continue;
            }
            let preds: Vec<KunaNodeId> = if self.post {
                graph.get_succs(u)?.to_vec()
            } else {
                graph.get_preds(u)?.to_vec()
            };
            if preds.len() < 2 {
                continue;
            }
            let du = self.doms[&u];
            for v0 in preds {
                if !self.doms.contains_key(&v0) {
                    continue;
                }
                let mut v = v0;
                while v != du {
                    res.entry(v).or_default().insert(pool.key(u));
                    match self.doms.get(&v) {
                        Some(&nx) => v = nx,
                        None => {
                            return Err(KunaError::lowlevel(
                                "kuna regiongraph: broken dom chain in initDfs",
                            ))
                        }
                    }
                }
            }
        }
        Ok(res)
    }

    /// `doms` keys in `KunaNodeOrder` (the C++ `doms` is a `map<...,
    /// KunaNodeOrder>` over node pointers; here `doms` is keyed by raw id so we
    /// re-sort by the pool key for deterministic iteration).
    fn doms_in_order(&self, pool: &KunaNodePool) -> Vec<KunaNodeId> {
        let mut v: Vec<KunaNodeId> = self.doms.keys().copied().collect();
        v.sort_by(|&a, &b| pool.key(a).cmp(&pool.key(b)));
        v
    }

    /// Build the inverted tree if not yet built (C++ `updateInvertedDomtree`).
    fn update_inverted_domtree(&mut self, pool: &KunaNodePool) {
        if self.inverted_valid {
            return;
        }
        self.inverted_valid = true;
        // C++ iterates `doms` (pointer order) appending `first` to
        // invertedDomTree[second].  The per-dominator list order is
        // observable downstream (graphUpdated dominatee re-pointing), so
        // iterate in KunaNodeOrder for a deterministic build.
        for u in self.doms_in_order(pool) {
            let d = self.doms[&u];
            self.inverted_dom_tree.entry(d).or_default().push(u);
        }
    }

    /// Immediate dominator (`None` if absent) (C++ `idom`).
    pub fn idom(&self, n: KunaNodeId) -> Option<KunaNodeId> {
        self.doms.get(&n).copied()
    }

    /// Dominance frontier (empty set if absent) (C++ `df`).
    pub fn df(
        &mut self,
        pool: &KunaNodePool,
        graph: &KunaRegionGraph,
        n: KunaNodeId,
    ) -> KunaResult<KunaNodeSet> {
        if !self.dfs_valid {
            self.dfs_valid = true;
            self.dfs = self.compute_dfs(pool, graph)?;
        }
        Ok(self.dfs.get(&n).cloned().unwrap_or_default())
    }

    /// Does `dominator` (post-)dominate `n`? (C++ `dominates`).
    pub fn dominates(&self, dominator: KunaNodeId, n: KunaNodeId) -> bool {
        let mut cur: Option<KunaNodeId> = Some(n);
        while let Some(c) = cur {
            if c == dominator {
                return true;
            }
            cur = match self.idom(c) {
                Some(d) if c != d => Some(d),
                _ => None,
            };
        }
        false
    }

    /// Patch after nodes were replaced by `new_node` (C++ `graphUpdated`).
    pub fn graph_updated(
        &mut self,
        pool: &KunaNodePool,
        new_node: KunaNodeId,
        replaced_nodes: &KunaNodeSet,
        replaced_head: KunaNodeId,
    ) -> KunaResult<()> {
        self.update_inverted_domtree(pool);

        // Climb out of the replaced set to find the new node's dominator.
        let mut new_dom = *self
            .doms
            .get(&replaced_head)
            .ok_or_else(|| KunaError::lowlevel("kuna regiongraph: replaced head has no dominator"))?;
        while replaced_nodes.contains(&pool.key(new_dom)) && new_dom != self.start {
            new_dom = *self.doms.get(&new_dom).ok_or_else(|| {
                KunaError::lowlevel("kuna regiongraph: broken dom chain in graphUpdated")
            })?;
        }
        if replaced_nodes.contains(&pool.key(self.start)) {
            self.start = new_node;
        }
        if replaced_nodes.contains(&pool.key(new_dom)) {
            new_dom = new_node;
        }

        // Re-point all dominatees of replaced nodes at the new node.
        let mut new_node_doms: Vec<KunaNodeId> = Vec::new();
        for ri in replaced_nodes.iter() {
            if let Some(dtees) = self.inverted_dom_tree.get(&ri.id) {
                let dtees = dtees.clone();
                for d in dtees {
                    self.doms.insert(d, new_node);
                    new_node_doms.push(d);
                }
            }
        }
        self.doms.insert(new_node, new_dom);

        if self.dfs_valid {
            if let Some(hi) = self.dfs.get(&replaced_head).cloned() {
                self.dfs.insert(new_node, hi);
            }
            for ri in replaced_nodes.iter() {
                let rn = ri.id;
                self.dfs.remove(&rn);
                let rk = pool.key(rn);
                let nk = pool.key(new_node);
                for fset in self.dfs.values_mut() {
                    if fset.remove(&rk) {
                        fset.insert(nk);
                    }
                }
            }
        }

        // Keep the inverted dom tree up to date.
        self.inverted_dom_tree.entry(new_dom).or_default().push(new_node);
        self.inverted_dom_tree.insert(new_node, new_node_doms);
        for ri in replaced_nodes.iter() {
            let rn = ri.id;
            if let Some(&d) = self.doms.get(&rn) {
                self.doms.remove(&rn);
                let lst = self.inverted_dom_tree.get_mut(&d).unwrap();
                let mut found = false;
                if let Some(pos) = lst.iter().position(|&x| x == rn) {
                    lst.remove(pos);
                    found = true;
                }
                if !found {
                    return Err(KunaError::lowlevel(
                        "kuna regiongraph: inverted dom tree inconsistent",
                    ));
                }
            }
            self.inverted_dom_tree.remove(&rn);
        }
        Ok(())
    }

    /// Recompute from scratch and compare (port of `_debug_check` / C++
    /// `verify`).
    pub fn verify(&self, pool: &KunaNodePool, graph: &KunaRegionGraph) -> KunaResult<()> {
        let true_doms = self.compute_doms(pool, graph)?;
        if true_doms.len() != self.doms.len() {
            return Err(KunaError::lowlevel(
                "kuna regiongraph: incremental dominators diverged (size)",
            ));
        }
        for (k, v) in true_doms.iter() {
            match self.doms.get(k) {
                Some(dv) if dv == v => {}
                _ => {
                    return Err(KunaError::lowlevel(
                        "kuna regiongraph: incremental dominators diverged",
                    ))
                }
            }
        }
        if self.dfs_valid {
            let true_dfs = self.compute_dfs(pool, graph)?;
            if true_dfs.len() != self.dfs.len() {
                return Err(KunaError::lowlevel(
                    "kuna regiongraph: incremental frontiers diverged (size)",
                ));
            }
            for (k, v) in true_dfs.iter() {
                match self.dfs.get(k) {
                    Some(dv) if dv == v => {}
                    _ => {
                        return Err(KunaError::lowlevel(
                            "kuna regiongraph: incremental frontiers diverged",
                        ))
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: a pool plus a name->id table for building test graphs by addr.
    struct Builder {
        pool: KunaNodePool,
        next_ident: uint4,
    }

    impl Builder {
        fn new() -> Builder {
            Builder { pool: KunaNodePool::new(), next_ident: 0 }
        }

        /// Allocate a synthetic block node at `addr` (ident auto-increments,
        /// matching the deterministic creation-index tiebreaker).
        fn node(&mut self, addr: uintb) -> KunaNodeId {
            let id = self.next_ident;
            self.next_ident += 1;
            self.pool.make(NodeKind::Block, addr, id)
        }

        fn graph(&self, edges: &[(KunaNodeId, KunaNodeId)], extra: &[KunaNodeId]) -> KunaRegionGraph {
            let mut g = KunaRegionGraph::new();
            for &n in extra {
                g.add_node(&self.pool, n);
            }
            for &(a, b) in edges {
                g.add_edge(&self.pool, a, b);
            }
            g
        }

        fn set(&self, ids: &[KunaNodeId]) -> KunaNodeSet {
            let mut s = KunaNodeSet::new();
            for &i in ids {
                s.insert(self.pool.key(i));
            }
            s
        }
    }

    /// Reachability after removing one node. This deliberately does not use
    /// dominator code or traversal order, so it can serve as a small oracle.
    fn reachable_without(
        graph: &KunaRegionGraph,
        start: KunaNodeId,
        removed: Option<KunaNodeId>,
    ) -> BTreeSet<KunaNodeId> {
        if removed == Some(start) {
            return BTreeSet::new();
        }
        let mut reachable = BTreeSet::new();
        let mut pending = vec![start];
        while let Some(node) = pending.pop() {
            if removed == Some(node) || !reachable.insert(node) {
                continue;
            }
            pending.extend_from_slice(graph.get_succs(node).unwrap());
        }
        reachable
    }

    /// Compute immediate dominators by the definition: a node dominates a
    /// reachable target iff deleting it makes that target unreachable.
    fn idom_by_removal(
        graph: &KunaRegionGraph,
        start: KunaNodeId,
    ) -> BTreeMap<KunaNodeId, KunaNodeId> {
        let reachable = reachable_without(graph, start, None);
        let mut dominators = BTreeMap::<KunaNodeId, BTreeSet<KunaNodeId>>::new();
        for &node in &reachable {
            let mut node_dominators = BTreeSet::new();
            for &candidate in &reachable {
                if candidate == node || !reachable_without(graph, start, Some(candidate)).contains(&node) {
                    node_dominators.insert(candidate);
                }
            }
            dominators.insert(node, node_dominators);
        }

        let mut result = BTreeMap::new();
        for &node in &reachable {
            if node == start {
                result.insert(start, start);
                continue;
            }
            let strict_dominators: BTreeSet<KunaNodeId> = dominators[&node]
                .iter()
                .copied()
                .filter(|&candidate| candidate != node)
                .collect();
            let immediate = strict_dominators
                .iter()
                .copied()
                .find(|candidate| dominators[candidate] == strict_dominators)
                .expect("every reachable non-entry node has an immediate dominator");
            result.insert(node, immediate);
        }
        result
    }

    #[test]
    fn node_order_addr_then_ident() {
        let mut b = Builder::new();
        let n0 = b.node(0x100); // ident 0
        let n1 = b.node(0x100); // ident 1, same addr
        let n2 = b.node(0x080); // lower addr
        let g = b.graph(&[], &[n0, n1, n2]);
        let mut nodes = Vec::new();
        g.get_nodes(&mut nodes);
        // (addr, ident) order: 0x080/2, 0x100/0, 0x100/1.
        assert_eq!(nodes, vec![n2, n0, n1]);
    }

    #[test]
    fn node_index_preserves_order_through_removal_and_reinsertion() {
        let mut b = Builder::new();
        let nodes: Vec<_> = (0..48).map(|i| b.node((i * 7) % 4)).collect();
        let root = nodes[7];
        let mut g = b.graph(&[], &[]);
        for &n in nodes.iter().rev() {
            g.add_edge(&b.pool, root, n);
            g.add_edge(&b.pool, n, root);
            g.add_edge(&b.pool, n, root);
        }
        let mut snapshot = g.clone();
        let mut ordered = nodes.clone();
        ordered.sort_by_key(|&n| b.pool.key(n));
        assert_eq!(snapshot.node_keys().map(|k| k.id).collect::<Vec<_>>(), ordered);
        for &n in nodes.iter().step_by(2) {
            g.remove_node(n);
            assert!(!g.contains_node(n));
            assert!(g.get_succs(n).is_err() && g.get_preds(n).is_err());
        }
        let mut expected: Vec<_> = nodes.iter().skip(1).step_by(2).copied().rev().collect();
        assert_eq!(g.get_preds(root).unwrap(), expected);
        for &n in nodes.iter().step_by(2) {
            g.add_edge(&b.pool, root, n);
            expected.push(n);
        }
        assert_eq!(g.get_succs(root).unwrap(), expected);
        assert_eq!(g.node_keys().map(|k| k.id).collect::<Vec<_>>(), ordered);
        g.remove_node(root);
        assert_eq!(g.num_edges(), 0);
        assert_eq!(snapshot.num_edges(), 95);
        snapshot.clear();
        assert_eq!(snapshot.num_nodes(), 0);
        assert!(snapshot.node_keys().next().is_none());
    }

    #[test]
    fn edge_dedup_and_self_loop() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let c = b.node(0x20);
        let mut g = b.graph(&[(a, c), (a, c)], &[]); // duplicate
        assert_eq!(g.num_edges(), 1);
        g.add_edge(&b.pool, a, a); // self-loop
        assert!(g.has_edge(a, a));
        assert_eq!(g.size_out(a).unwrap(), 2);
        assert_eq!(g.size_in(a).unwrap(), 1);
        g.remove_node(a);
        assert!(!g.contains_node(a));
        // c's preds list no longer references a.
        assert_eq!(g.size_in(c).unwrap(), 0);
    }

    #[test]
    fn sorted_succs_determinism() {
        let mut b = Builder::new();
        let s = b.node(0x00);
        let hi = b.node(0x300);
        let lo = b.node(0x100);
        let mid = b.node(0x200);
        // Insert edges out of insertion order; getSuccs preserves insertion,
        // getSortedSuccs imposes KunaNodeOrder.
        let g = b.graph(&[(s, hi), (s, lo), (s, mid)], &[]);
        assert_eq!(g.get_succs(s).unwrap(), &[hi, lo, mid]);
        assert_eq!(g.get_sorted_succs(&b.pool, s).unwrap(), vec![lo, mid, hi]);
    }

    #[test]
    fn back_edges_simple_loop() {
        // a -> b -> c -> b  (back edge c->b); plus c -> d
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (bb, c), (c, bb), (c, d)], &[]);
        let mut be = Vec::new();
        kuna_dfs_back_edges(&b.pool, &g, a, &mut be).unwrap();
        assert_eq!(be, vec![(c, bb)]);
    }

    #[test]
    fn back_edges_self_loop() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let c = b.node(0x20);
        let g = b.graph(&[(a, c), (c, c)], &[]);
        let mut be = Vec::new();
        kuna_dfs_back_edges(&b.pool, &g, a, &mut be).unwrap();
        assert_eq!(be, vec![(c, c)]);
    }

    #[test]
    fn postorder_deterministic_diamond() {
        // a -> b, a -> c, b -> d, c -> d
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (a, c), (bb, d), (c, d)], &[]);
        let mut po = Vec::new();
        kuna_dfs_postorder_deterministic(&b.pool, &g, a, &mut po).unwrap();
        // Successors pushed ascending => largest (c@0x30) explored first.
        // c -> d (d finishes), c finishes, then b (d already visited) finishes,
        // then a.  Postorder: d, c, b, a.
        assert_eq!(po, vec![d, c, bb, a]);
        // a must be last (root finishes last); d first (sink).
        assert_eq!(*po.last().unwrap(), a);
    }

    #[test]
    fn topo_sort_acyclic_is_reverse_postorder() {
        // Linear chain a -> b -> c: quasi-topo == topological order.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let g = b.graph(&[(a, bb), (bb, c)], &[]);
        let mut order = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &g, &mut order).unwrap();
        assert_eq!(order, vec![a, bb, c]);
    }

    #[test]
    fn singleton_self_edges_do_not_hide_the_heads() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let mid = b.node(0x20);
        let z = b.node(0x30);
        for (start, end) in [(a, z), (z, a)] {
            let g = b.graph(&[(start, start), (start, mid), (mid, mid), (mid, end), (end, end)], &[]);
            let mut order = Vec::new();
            kuna_quasi_topo_sort(&b.pool, &g, &mut order).unwrap();
            assert_eq!(order, vec![start, mid, end]);
        }
    }

    #[test]
    fn topo_sort_single_and_empty() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let g = b.graph(&[], &[a]);
        let mut order = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &g, &mut order).unwrap();
        assert_eq!(order, vec![a]);

        let g2 = KunaRegionGraph::new();
        let mut order2 = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &g2, &mut order2).unwrap();
        assert!(order2.is_empty());
    }

    #[test]
    fn topo_sort_with_scc() {
        // a -> b -> c -> b (SCC {b,c}); c -> d.  Expansion: a, then SCC head b,
        // then the rest of the SCC, then d.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (bb, c), (c, bb), (c, d)], &[]);
        let mut order = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &g, &mut order).unwrap();
        // a precedes the SCC; the SCC ({b,c}) precedes d; head of SCC is b
        // (single successor of a inside the SCC).  d last.
        assert_eq!(order.len(), 4);
        assert_eq!(order[0], a);
        let pos_b = order.iter().position(|&x| x == bb).unwrap();
        let pos_c = order.iter().position(|&x| x == c).unwrap();
        let pos_d = order.iter().position(|&x| x == d).unwrap();
        assert!(pos_b < pos_c, "loop head b before c");
        assert!(pos_c < pos_d, "scc before d");
    }

    #[test]
    fn topo_sort_keeps_the_suffix_of_each_nested_component_in_order() {
        let mut b = Builder::new();
        let chain: Vec<_> = (0..128).map(|i| b.node(0x1000 + i)).collect();
        let exits: Vec<_> = (0..128).map(|i| b.node(0x2000 + i)).collect();
        let before = b.node(0x10);
        let after = b.node(0x20);
        let mut edges = vec![(before, after), (after, before), (after, chain[0])];
        for pair in chain.windows(2) {
            edges.push((pair[0], pair[1]));
            edges.push((pair[1], pair[0]));
        }
        for (&node, &exit) in chain.iter().zip(&exits) {
            edges.push((node, exit));
            edges.push((exit, node));
        }
        let graph = b.graph(&edges, &[]);
        let mut order = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &graph, &mut order).unwrap();
        let mut expected = vec![before, after];
        expected.extend(chain);
        expected.extend(exits.into_iter().rev());
        assert_eq!(order, expected);
        assert_eq!(graph.num_edges() as usize, edges.len());
    }

    #[test]
    fn dense_component_stops_at_the_same_edge_count() {
        let mut b = Builder::new();
        let nodes: Vec<_> = (0..3005).map(|i| b.node(i)).collect();
        let mut edges = Vec::new();
        for pair in nodes.windows(2) {
            edges.push((pair[0], pair[1]));
            edges.push((pair[1], pair[0]));
        }
        let mut graph = b.graph(&edges, &[]);
        open_component(&b.pool, &mut graph, nodes[0]).unwrap();
        let limit = (graph.num_nodes() as f64 * 1.4) as usize;
        assert_eq!(graph.num_edges() as usize, limit);
        let removed = edges.len() - limit;
        for (i, pair) in nodes.windows(2).enumerate() {
            assert!(graph.has_edge(pair[0], pair[1]));
            assert_eq!(graph.has_edge(pair[1], pair[0]), i >= removed);
        }
    }

    #[test]
    fn multi_entry_head_matches_all_pairs_distances() {
        let mut b = Builder::new();
        let nodes = [b.node(1), b.node(2), b.node(3), b.node(4)];
        // All directed four-node graphs, including unreachable and tied
        // candidates. The fourth node can shorten paths between the first three.
        for mask in 0..4096 {
            let mut edges = Vec::new();
            let mut dist = [[100; 4]; 4];
            let mut bit = 1;
            for i in 0..4 {
                for j in 0..4 {
                    if i == j {
                        dist[i][j] = 0;
                        continue;
                    }
                    if mask & bit != 0 {
                        edges.push((nodes[i], nodes[j]));
                        dist[i][j] = 1;
                    }
                    bit <<= 1;
                }
            }
            for k in 0..4 {
                for i in 0..4 {
                    for j in 0..4 {
                        dist[i][j] = dist[i][j].min(dist[i][k] + dist[k][j]);
                    }
                }
            }
            let g = b.graph(&edges, &nodes);
            for n in 2..=4 {
                let result = closest_entry(&g, &nodes[..n]);
                if dist[..n].iter().any(|d| d[..n].contains(&100)) {
                    assert!(result.is_err());
                } else {
                    let best = (0..n).rev().min_by_key(|&i| dist[i][..n].iter().sum::<int4>()).unwrap();
                    assert_eq!(result.unwrap(), nodes[best], "mask {mask}, candidates {n}");
                }
            }
        }
    }

    #[test]
    fn topo_sort_orders_scc_exits_by_first_edge_on_a_key_tie() {
        let mut b = Builder::new();
        let entry = b.node(0);
        let first = b.node(1);
        let second = b.node(uintb::MAX);
        let x = b.pool.make(NodeKind::Block, 10, 42);
        let y = b.pool.make(NodeKind::Block, 10, 42);
        let solo = b.node(11);
        let graph = b.graph(
            &[
                (entry, first),
                (first, second),
                (second, first),
                (second, x),
                (first, y),
                (second, y),
                (solo, solo),
            ],
            &[],
        );
        let mut order = Vec::new();
        kuna_quasi_topo_sort(&b.pool, &graph, &mut order).unwrap();
        assert_eq!(order, vec![entry, first, second, y, x, solo]);
    }

    #[test]
    fn immediate_dominators_diamond() {
        // a -> b, a -> c, b -> d, c -> d.  idom(d) == a.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (a, c), (bb, d), (c, d)], &[]);
        let mut idom = BTreeMap::new();
        kuna_immediate_dominators(&b.pool, &g, a, &mut idom).unwrap();
        assert_eq!(idom[&a], a);
        assert_eq!(idom[&bb], a);
        assert_eq!(idom[&c], a);
        assert_eq!(idom[&d], a);
        assert!(kuna_dominates(&idom, a, d));
        assert!(!kuna_dominates(&idom, bb, d));
    }

    #[test]
    fn immediate_dominators_chain() {
        // a -> b -> c -> d (idom is the predecessor each step).
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (bb, c), (c, d)], &[]);
        let mut idom = BTreeMap::new();
        kuna_immediate_dominators(&b.pool, &g, a, &mut idom).unwrap();
        assert_eq!(idom[&bb], a);
        assert_eq!(idom[&c], bb);
        assert_eq!(idom[&d], c);
    }

    #[test]
    fn immediate_dominators_match_removal_oracle_on_loops_and_unreachable_preds() {
        let mut b = Builder::new();
        let start = b.node(0x10);
        let loop_head = b.node(0x20);
        let loop_body = b.node(0x30);
        let irreducible_a = b.node(0x40);
        let irreducible_b = b.node(0x50);
        let irreducible_join = b.node(0x60);
        let exit = b.node(0x70);
        let unreachable_a = b.node(0x80);
        let unreachable_b = b.node(0x90);
        let unrelated = b.node(0xa0);
        let edges = [
            (start, loop_head),
            (loop_head, loop_body),
            (loop_body, loop_head),
            (loop_body, exit),
            (start, irreducible_a),
            (start, irreducible_b),
            (irreducible_a, irreducible_join),
            (irreducible_b, irreducible_join),
            (irreducible_join, irreducible_a),
            (irreducible_join, irreducible_b),
            (irreducible_join, irreducible_join),
            (irreducible_join, exit),
            (unreachable_a, unreachable_b),
            (unreachable_b, unreachable_a),
            (unreachable_a, exit),
        ];
        let nodes = [start, loop_head, loop_body, irreducible_a, irreducible_b, irreducible_join, exit];
        let graph = b.graph(&edges, &nodes);
        let mut reversed_edges = edges.to_vec();
        reversed_edges.reverse();
        let permuted_graph = b.graph(&reversed_edges, &nodes);
        let expected = idom_by_removal(&graph, start);

        let mut actual = BTreeMap::new();
        actual.insert(unrelated, unrelated);
        kuna_immediate_dominators(&b.pool, &graph, start, &mut actual).unwrap();
        for (&node, &parent) in &expected {
            assert_eq!(actual.get(&node), Some(&parent), "node {node:?}");
        }
        assert_eq!(actual.get(&unrelated), Some(&unrelated));
        assert!(!actual.contains_key(&unreachable_a));
        assert!(!actual.contains_key(&unreachable_b));

        let mut permuted = BTreeMap::new();
        permuted.insert(unrelated, unrelated);
        kuna_immediate_dominators(&b.pool, &permuted_graph, start, &mut permuted).unwrap();
        assert_eq!(permuted, actual, "edge insertion order must not change dominators");
    }

    #[test]
    fn generated_graph_dominators_match_removal_oracle_in_both_edge_orders() {
        let mut random = 0x3a96_fda7_104d_b82cu64;
        for sample in 0..64 {
            let mut b = Builder::new();
            for n in 0..32 {
                b.node(0x1000 + n);
            }
            let nodes: Vec<_> = (0..2 + sample % 6)
                .map(|n| b.node((n % 3) * 0x10))
                .collect();
            let mut edges = Vec::new();
            for &from in &nodes {
                for &to in &nodes {
                    random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                    if random >> 62 == 0 {
                        edges.push((from, to));
                    }
                }
            }
            let graph = b.graph(&edges, &nodes);
            let expected = idom_by_removal(&graph, nodes[0]);
            let mut actual = BTreeMap::new();
            kuna_immediate_dominators(&b.pool, &graph, nodes[0], &mut actual).unwrap();
            assert_eq!(actual, expected, "generated graph {sample}");
            edges.reverse();
            let reversed = b.graph(&edges, &nodes);
            let mut actual = BTreeMap::new();
            kuna_immediate_dominators(&b.pool, &reversed, nodes[0], &mut actual).unwrap();
            assert_eq!(actual, expected, "reversed edge order in graph {sample}");
        }
    }

    #[test]
    fn subgraph_between_nodes_basic() {
        // a -> b -> c -> e ; a -> d -> e ; b -> f (dead-ends, pruned).
        // source=a, frontier={e}, includeFrontier=true.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let e = b.node(0x50);
        let f = b.node(0x60); // dead-end off b
        let g = b.graph(&[(a, bb), (bb, c), (c, e), (a, d), (d, e), (bb, f)], &[]);
        let frontier = b.set(&[e]);
        let mut res = KunaRegionGraph::new();
        kuna_subgraph_between_nodes(&b.pool, &g, a, &frontier, true, &mut res).unwrap();
        // f can't reach e -> pruned; e kept (includeFrontier).
        assert!(!res.contains_node(f));
        assert!(res.contains_node(e));
        assert!(res.contains_node(a));
        assert!(res.contains_node(bb));
        assert!(res.contains_node(c));
        assert!(res.contains_node(d));

        // Now exclude the frontier.
        let mut res2 = KunaRegionGraph::new();
        kuna_subgraph_between_nodes(&b.pool, &g, a, &frontier, false, &mut res2).unwrap();
        assert!(!res2.contains_node(e));
    }

    /// angr's `subgraph_between_nodes` as first ported: cut the edges into
    /// `source` on a copy of the graph, then walk the copy.
    fn slice_on_a_copy(
        pool: &KunaNodePool,
        g: &KunaRegionGraph,
        source: KunaNodeId,
        frontier: &KunaNodeSet,
        include_frontier: bool,
    ) -> KunaRegionGraph {
        let mut graph = g.clone();
        let mut src_in = Vec::new();
        graph.in_edges(source, &mut src_in).unwrap();
        for (a, b) in src_in {
            graph.remove_edge(a, b);
        }
        let mut can_reach = BTreeSet::new();
        let mut queue: Vec<KunaNodeId> = frontier.iter().map(|k| k.id).collect();
        can_reach.extend(queue.iter().copied());
        let mut pos = 0;
        while pos < queue.len() {
            let cur = queue[pos];
            pos += 1;
            for p in graph.get_preds(cur).unwrap().to_vec() {
                if can_reach.insert(p) {
                    queue.push(p);
                }
            }
        }
        let mut res = KunaRegionGraph::new();
        let mut queue = vec![source];
        let mut traversed = BTreeSet::new();
        let mut pos = 0;
        while pos < queue.len() {
            let node = queue[pos];
            pos += 1;
            if !traversed.insert(node) {
                continue;
            }
            for succ in graph.get_succs(node).unwrap().to_vec() {
                if res.has_edge(node, succ) {
                    continue;
                }
                res.add_edge(pool, node, succ);
                if !traversed.contains(&succ) && !frontier.contains(&pool.key(succ)) && can_reach.contains(&succ) {
                    queue.push(succ);
                }
            }
        }
        loop {
            let dangling: Vec<KunaNodeId> = res
                .iter_adj()
                .filter(|(k, adj)| {
                    k.id != source && !frontier.contains(k) && (adj.succs.is_empty() || adj.preds.is_empty())
                })
                .map(|(k, _)| k.id)
                .collect();
            if dangling.is_empty() {
                break;
            }
            for n in dangling {
                res.remove_node(n);
            }
        }
        if !include_frontier {
            for fk in frontier.iter() {
                res.remove_node(fk.id);
            }
        }
        res
    }

    #[test]
    fn a_slice_matches_the_slice_of_a_copy_and_holds_every_node_its_walk_visits() {
        let mut random = 0x9c1d_44e2_0b7f_35a1u64;
        let mut next = |n: u64| {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (random >> 33) % n
        };
        let mut visited_any = 0;
        for sample in 0..300 {
            let mut b = Builder::new();
            let nodes: Vec<_> = (0..3 + sample % 9).map(|n| b.node(0x10 * (n % 5))).collect();
            let mut edges = Vec::new();
            for &from in &nodes {
                for &to in &nodes {
                    if next(4) == 0 {
                        edges.push((from, to));
                    }
                }
            }
            let g = b.graph(&edges, &nodes);
            for &source in &nodes {
                let picked: Vec<_> = nodes.iter().copied().filter(|_| next(3) == 0).collect();
                let frontier = b.set(&picked);
                for include in [true, false] {
                    let mut res = KunaRegionGraph::new();
                    kuna_subgraph_between_nodes(&b.pool, &g, source, &frontier, include, &mut res).unwrap();
                    let copy = slice_on_a_copy(&b.pool, &g, source, &frontier, include);
                    assert_eq!(format!("{res:?}"), format!("{copy:?}"), "graph {sample}");
                }
                let mut res = KunaRegionGraph::new();
                kuna_subgraph_between_nodes(&b.pool, &g, source, &frontier, true, &mut res).unwrap();
                let mut visited = Vec::new();
                let hit = kuna_slice_visits(&g, &b.pool, source, &frontier, |n| {
                    visited.push(n);
                    false
                });
                assert!(!hit.unwrap());
                for n in visited.iter().filter(|&&n| n != source) {
                    assert!(res.contains_node(*n), "graph {sample}: visited {n:?} is not in the slice");
                    visited_any += 1;
                }
                let target = visited.last().copied();
                let stops = kuna_slice_visits(&g, &b.pool, source, &frontier, |n| Some(n) == target);
                assert_eq!(stops.unwrap(), target.is_some());
            }
        }
        assert!(visited_any > 500, "{visited_any}");
    }

    #[test]
    fn subgraph_between_nodes_errors() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let c = b.node(0x20);
        let orphan = b.node(0x99);
        let g = b.graph(&[(a, c)], &[]);
        let empty = KunaNodeSet::new();
        // source not in graph.
        assert!(kuna_subgraph_between_nodes(&b.pool, &g, orphan, &empty, true, &mut KunaRegionGraph::new())
            .is_err());
        // frontier node not in graph.
        let bad_front = b.set(&[orphan]);
        assert!(kuna_subgraph_between_nodes(&b.pool, &g, a, &bad_front, true, &mut KunaRegionGraph::new())
            .is_err());
        assert!(kuna_slice_visits(&g, &b.pool, orphan, &empty, |_| true).is_err());
        assert!(kuna_slice_visits(&g, &b.pool, a, &bad_front, |_| true).is_err());
    }

    #[test]
    fn incremental_dominators_match_scratch() {
        // a -> b, a -> c, b -> d, c -> d, d -> e.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let e = b.node(0x50);
        let g = b.graph(&[(a, bb), (a, c), (bb, d), (c, d), (d, e)], &[]);
        let dom = KunaIncrementalDominators::new(&b.pool, &g, a, false).unwrap();
        assert_eq!(dom.idom(a), Some(a));
        assert_eq!(dom.idom(d), Some(a));
        assert_eq!(dom.idom(e), Some(d));
        dom.verify(&b.pool, &g).unwrap();
        // dominates climbs the idom chain.
        assert!(dom.dominates(a, e));
        assert!(dom.dominates(d, e));
        assert!(!dom.dominates(bb, e));
    }

    #[test]
    fn incremental_dominators_frontier() {
        // Classic diamond: df(b) and df(c) are both {d}.
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let g = b.graph(&[(a, bb), (a, c), (bb, d), (c, d)], &[]);
        let mut dom = KunaIncrementalDominators::new(&b.pool, &g, a, false).unwrap();
        let dfb = dom.df(&b.pool, &g, bb).unwrap();
        let dfc = dom.df(&b.pool, &g, c).unwrap();
        assert_eq!(dfb, b.set(&[d]));
        assert_eq!(dfc, b.set(&[d]));
        dom.verify(&b.pool, &g).unwrap();
    }

    #[test]
    fn incremental_dominators_patch_after_merge() {
        // Collapse a proper single-entry/single-exit region (a sequential
        // sub-chain) into one node and patch the dominators, then verify
        // against a from-scratch computation on the updated graph.  This is the
        // contract `graph_updated` is built on (angr only ever collapses a real
        // region; the dominatees of the replaced nodes re-point to the new
        // node, and nothing outside the region changes dominator).
        //   before: a -> b -> c -> d -> e
        //   merge {b,c} -> m, replaced_head = b (the region entry)
        //   after:  a -> m -> d -> e
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let d = b.node(0x40);
        let e = b.node(0x50);
        let g = b.graph(&[(a, bb), (bb, c), (c, d), (d, e)], &[]);
        let mut dom = KunaIncrementalDominators::new(&b.pool, &g, a, false).unwrap();
        // Touch frontiers so patching exercises the dfs path too.
        let _ = dom.df(&b.pool, &g, bb).unwrap();

        // Allocate the merged node and build the updated graph.
        let m = b.node(0x20); // same addr as the replaced head b
        let g2 = b.graph(&[(a, m), (m, d), (d, e)], &[]);

        let replaced = b.set(&[bb, c]);
        dom.graph_updated(&b.pool, m, &replaced, bb).unwrap();

        // After the patch the incremental dominators must equal a from-scratch
        // computation over the updated graph: a -> m -> d -> e.
        assert_eq!(dom.idom(a), Some(a));
        assert_eq!(dom.idom(m), Some(a));
        assert_eq!(dom.idom(d), Some(m));
        assert_eq!(dom.idom(e), Some(d));
        assert_eq!(dom.idom(bb), None); // b folded into m
        assert_eq!(dom.idom(c), None); // c folded into m
        dom.verify(&b.pool, &g2).unwrap();
    }

    #[test]
    fn post_dominators_reversed() {
        // a -> b -> c, computing post-dominators rooted at c (the sink).
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let g = b.graph(&[(a, bb), (bb, c)], &[]);
        let dom = KunaIncrementalDominators::new(&b.pool, &g, c, true).unwrap();
        // Post-dominator tree over reversed edges: c pdom of b, b pdom of a.
        assert_eq!(dom.idom(c), Some(c));
        assert_eq!(dom.idom(bb), Some(c));
        assert_eq!(dom.idom(a), Some(bb));
        dom.verify(&b.pool, &g).unwrap();
    }

    #[test]
    fn induced_and_reversed_copies() {
        let mut b = Builder::new();
        let a = b.node(0x10);
        let bb = b.node(0x20);
        let c = b.node(0x30);
        let g = b.graph(&[(a, bb), (bb, c), (a, c)], &[]);

        // Induced on {a, b}: only edge a -> b survives.
        let keep = b.set(&[a, bb]);
        let mut ind = KunaRegionGraph::new();
        g.induced(&b.pool, &keep, &mut ind);
        assert_eq!(ind.num_nodes(), 2);
        assert!(ind.has_edge(a, bb));
        assert!(!ind.has_edge(a, c));

        // Reversed: every edge flips, node set preserved.
        let mut rev = KunaRegionGraph::new();
        g.build_reversed(&b.pool, &mut rev);
        assert!(rev.has_edge(bb, a));
        assert!(rev.has_edge(c, bb));
        assert!(rev.has_edge(c, a));
        assert_eq!(rev.num_nodes(), 3);
    }
}
