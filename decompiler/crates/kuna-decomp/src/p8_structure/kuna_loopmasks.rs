//! Prove that several identified loops need no edge refinement in one
//! traversal of the current components. Each bit names one loop. The
//! address sets survive a fold, but the live edges are checked afresh.

use crate::block::BlockGraph;
use crate::context::BlockId;
use crate::kuna_fasthash::FxHashMap;
use crate::p7_regions::kuna_regionid::KunaCyclicLoop;
use kuna_base::types::uintb;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default)]
struct Membership {
    body: u64,
    head: u64,
}

pub(super) struct LoopMasks {
    addresses: FxHashMap<uintb, Membership>,
    live: slotmap::SecondaryMap<BlockId, Membership>,
    settled: u64,
}

impl LoopMasks {
    /// Give the largest bodies priority. Unindexed heads take the usual path.
    pub(super) fn new(loops: &BTreeMap<uintb, KunaCyclicLoop>) -> Self {
        let mut bodies: Vec<_> = loops.values().filter(|l| l.body.contains(&l.head_addr)).collect();
        bodies.sort_by_key(|l| std::cmp::Reverse(l.body.len()));
        let mut addresses = FxHashMap::<_, Membership>::default();
        for (i, region) in bodies.into_iter().take(64).enumerate() {
            let bit = 1u64 << i;
            addresses.entry(region.head_addr).or_default().head = bit;
            for &addr in &region.body {
                addresses.entry(addr).or_default().body |= bit;
            }
        }
        Self { addresses, live: slotmap::SecondaryMap::new(), settled: 0 }
    }

    /// An eligible loop has one unambiguous head, no middle entries and
    /// at most one preheader, one live latch and one exit. These are exactly
    /// the boundaries tested before edge edits in `refine_loop_edges`.
    pub(super) fn refresh(
        &mut self,
        graph: &BlockGraph,
        components: impl Iterator<Item = (BlockId, Option<uintb>)>,
    ) {
        self.live.clear();
        let (mut heads, mut retry) = (0, 0);
        for (id, addr) in components {
            let m = addr.and_then(|a| self.addresses.get(&a)).copied().unwrap_or_default();
            retry |= heads & m.head;
            heads |= m.head;
            self.live.insert(id, m);
        }
        let (mut exits, mut latches) = (0, 0);
        for (id, src) in &self.live {
            let b = graph.block(id);
            let mut entered = 0;
            for i in 0..b.size_in() {
                let Some(pred) = self.live.get(b.get_in(i)) else {
                    retry |= src.body;
                    continue;
                };
                if !b.is_back_edge_in(i) && !b.is_goto_in(i) {
                    let outside = src.head & !pred.body;
                    retry |= entered & outside;
                    entered |= outside;
                }
            }
            for e in 0..b.size_out() {
                if b.is_goto_out(e) {
                    continue;
                }
                let Some(dst) = self.live.get(b.get_out(e)) else {
                    retry |= src.body;
                    continue;
                };
                if b.is_back_edge_out(e) {
                    retry |= latches & dst.head;
                    latches |= dst.head;
                    continue;
                }
                let leaving = src.body & !dst.body;
                retry |= exits & leaving;
                exits |= leaving;
                // Crossing into a body anywhere except the head is a middle entry.
                retry |= dst.body & !src.body & !dst.head;
            }
        }
        self.settled = heads & !retry;
    }

    /// A large loop already has its live members marked for this round.
    /// For small loops keep using the address index to avoid a sparse scan.
    pub(super) fn body(
        &self,
        head: BlockId,
        addresses: usize,
    ) -> Option<impl Iterator<Item = BlockId> + '_> {
        let bit = self.live.get(head)?.head;
        if bit == 0 || self.live.capacity() > addresses.saturating_mul(8) {
            return None;
        }
        Some(self.live.iter().filter_map(move |(id, m)| (m.body & bit != 0).then_some(id)))
    }

    pub(super) fn settled(&self, head: BlockId) -> bool {
        self.live.get(head).is_some_and(|m| self.settled & m.head != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockKind, FlowBlock};

    #[test]
    fn batch_matches_individual_boundary_counts_across_edge_edits() {
        let mut graph = BlockGraph::new();
        let root = graph.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        graph.root = Some(root);
        let nodes: Vec<_> = (0..72).map(|_| graph.new_block(root)).collect();
        let mut loops = BTreeMap::new();
        for i in 0..70 {
            loops.insert(i, KunaCyclicLoop {
                head_addr: i,
                body: (i..70).collect(),
                exits: Default::default(),
            });
        }
        for i in 0..71 {
            graph.add_edge(nodes[i], nodes[i + 1]);
        }
        for i in 0..70 {
            graph.add_edge(nodes[69], nodes[i]);
            graph.set_back_edge(nodes[69], i as i32 + 1);
        }
        let mut masks = LoopMasks::new(&loops);
        let check = |masks: &mut LoopMasks, graph: &BlockGraph| {
            masks.refresh(graph, nodes.iter().enumerate().map(|(i, &id)| (id, Some(i as uintb))));
            for i in 0..64 {
                let inside = |b| nodes[i..70].contains(&b);
                if let Some(body) = masks.body(nodes[i], 70 - i) {
                    let mut ids: Vec<_> = body.collect();
                    ids.sort_unstable();
                    assert_eq!(ids, nodes[i..70]);
                }
                let mut exits = 0;
                let mut entries = 0;
                let mut mid = 0;
                let mut latches = 0;
                for &id in &nodes {
                    let b = graph.block(id);
                    for e in 0..b.size_out() {
                        if b.is_goto_out(e) {
                            continue;
                        }
                        let dst = b.get_out(e);
                        if b.is_back_edge_out(e) {
                            latches += usize::from(dst == nodes[i]);
                        } else if inside(id) && !inside(dst) {
                            exits += 1;
                        } else if !inside(id) && inside(dst) {
                            if dst == nodes[i] {
                                entries += 1;
                            } else {
                                mid += 1;
                            }
                        }
                    }
                }
                assert_eq!(masks.settled(nodes[i]), exits <= 1 && entries <= 1 && mid == 0 && latches <= 1);
            }
            assert!(!masks.settled(nodes[64]));
            assert!(masks.body(nodes[64], 70).is_none());
        };
        check(&mut masks, &graph);
        for (src, dst, back) in [(8, 21, false), (33, 70, false), (62, 11, true), (71, 9, false)] {
            let slot = graph.block(nodes[src]).size_out();
            graph.add_edge(nodes[src], nodes[dst]);
            if back {
                graph.set_back_edge(nodes[src], slot);
            }
            check(&mut masks, &graph);
            graph.set_goto_branch(nodes[src], slot).unwrap();
            check(&mut masks, &graph);
        }
        masks.refresh(&graph, nodes.iter().enumerate().map(|(i, &id)| (id, Some((i % 70) as uintb))));
        assert!(!masks.settled(nodes[0]));
        assert!(!masks.settled(nodes[70]));
        for head in [nodes[0], nodes[70]] {
            let mut ids: Vec<_> = masks.body(head, 70).unwrap().collect();
            ids.sort_unstable();
            assert_eq!(ids, nodes);
        }
        masks.refresh(&graph, [(nodes[0], Some(0)), (nodes[70], None)].into_iter());
        let ids: Vec<_> = masks.body(nodes[0], 70).unwrap().collect();
        assert_eq!(ids, [nodes[0]]);
    }
}
