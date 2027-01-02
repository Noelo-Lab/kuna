//! In a single-entry DAG, reverse postorder finalizes every predecessor before
//! its successors. A join's immediate dominator is the lowest common ancestor
//! of its predecessors. Binary lifting bounds each intersection by O(log V).

use super::{BlockGraph, BlockId};

/// Avoid a jump table for small graphs, straight lines and local diamonds.
/// The span of incoming edges at joins estimates the cost of parent walks.
/// Only the topological order check is required for correctness.
fn qualifies(g: &BlockGraph, order: &[BlockId], roots: &[BlockId], levels: usize) -> bool {
    if order.len() < 256 || roots != &order[..1] || g.arena[order[0]].size_in() != 0 {
        return false;
    }
    let mut span = 0usize;
    for (i, &id) in order.iter().enumerate() {
        let block = &g.arena[id];
        if block.index as usize != i || (i != 0 && block.size_in() == 0) {
            return false;
        }
        let mut first = i;
        for j in 0..block.size_in() {
            let pred = block.get_in(j);
            let p = g.arena[pred].index as usize;
            if p >= i || order[p] != pred {
                return false;
            }
            first = first.min(p);
        }
        // The iterative solver already handles direct entry successors cheaply.
        if block.size_in() > 1 && first != 0 {
            span = span.saturating_add(i - first);
        }
    }
    span >= order.len().saturating_mul(levels)
}

/// Row i stores the 2^k-th ancestors of block i. Block indices fit in int4.
struct Ancestors {
    levels: usize,
    up: Vec<u32>,
    depth: Vec<u32>,
}

impl Ancestors {
    fn new(count: usize, levels: usize) -> Option<Self> {
        let entries = count.checked_mul(levels)?;
        let mut up = Vec::new();
        up.try_reserve_exact(entries).ok()?;
        up.resize(entries, 0);
        Some(Self { levels, up, depth: vec![0; count] })
    }

    fn ancestor(&self, i: usize, k: usize) -> usize {
        self.up[i * self.levels + k] as usize
    }

    fn add(&mut self, i: usize, parent: usize) {
        self.depth[i] = self.depth[parent] + 1;
        self.up[i * self.levels] = parent as u32;
        for k in 1..self.levels {
            let half = self.ancestor(i, k - 1);
            self.up[i * self.levels + k] = self.ancestor(half, k - 1) as u32;
        }
    }

    fn intersect(&self, mut a: usize, mut b: usize) -> usize {
        if self.depth[a] < self.depth[b] {
            std::mem::swap(&mut a, &mut b);
        }
        let mut diff = self.depth[a] - self.depth[b];
        while diff != 0 {
            a = self.ancestor(a, diff.trailing_zeros() as usize);
            diff &= diff - 1;
        }
        if a == b {
            return a;
        }
        for k in (0..self.levels).rev() {
            let (x, y) = (self.ancestor(a, k), self.ancestor(b, k));
            if x != y {
                (a, b) = (x, y);
            }
        }
        self.ancestor(a, 0)
    }
}

/// Decline without modifying the graph if the general solver is needed.
pub(super) fn calculate(g: &mut BlockGraph, graph: BlockId, roots: &[BlockId]) -> bool {
    let order = &g.arena[graph].list;
    let levels = (usize::BITS - order.len().leading_zeros()) as usize;
    if !qualifies(g, order, roots, levels) {
        return false;
    }
    let Some(mut tree) = Ancestors::new(order.len(), levels) else { return false };
    for (i, &id) in order.iter().enumerate().skip(1) {
        let block = &g.arena[id];
        let pred = |j| g.arena[block.get_in(j)].index as usize;
        let mut parent = pred(0);
        for j in 1..block.size_in() {
            parent = tree.intersect(parent, pred(j));
            if parent == 0 {
                break;
            }
        }
        tree.add(i, parent);
    }
    g.arena[roots[0]].immed_dom = None;
    for i in 1..tree.depth.len() {
        let id = g.arena[graph].list[i];
        let parent = g.arena[graph].list[tree.ancestor(i, 0)];
        g.arena[id].immed_dom = Some(parent);
    }
    true
}
