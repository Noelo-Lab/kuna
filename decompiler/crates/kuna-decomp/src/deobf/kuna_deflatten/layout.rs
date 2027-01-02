use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode::{self, CPUI_BRANCH, CPUI_CBRANCH, CPUI_INT_EQUAL};
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::kuna_pcodeoverlay::{OverlayInsn, OverlayOp, PcodeOverlay};

use super::facts::At;
use super::walk::{Block, Exit, Graph};

mod dead;

use dead::without_dead_ops;

const ENTRY: usize = 0;
const GAP: u64 = 2;

pub(super) fn room(graph: &Graph) -> u64 {
    graph.blocks.len() as u64 * GAP
}

fn past_empty_blocks(blocks: &[Block]) -> Vec<usize> {
    let mut ends: Vec<Option<usize>> = vec![None; blocks.len()];
    let mut seen = vec![false; blocks.len()];
    let mut end_of = |from: usize| {
        let (mut at, mut chain) = (from, Vec::new());
        let end = loop {
            if let Some(end) = ends[at] {
                break end;
            }
            match &blocks[at] {
                Block {
                    ops,
                    exit: Exit::Jump(to),
                    ..
                } if ops.is_empty() && !seen[at] => {
                    seen[at] = true;
                    chain.push(at);
                    at = *to;
                }
                _ => break at,
            }
        };
        let cycle = chain.iter().position(|&id| id == end);
        for id in chain.split_off(cycle.unwrap_or(chain.len())) {
            ends[id] = Some(id);
        }
        for id in chain {
            ends[id] = Some(end);
        }
        end
    };
    (0..blocks.len()).map(&mut end_of).collect()
}

type Place = (Option<i32>, u64, u32);
type OpContent = (OpCode, Option<Place>, Vec<Place>);
type ExitContent = (u8, Option<Place>, Vec<u64>);

fn place(vn: &VarnodeData) -> Place {
    let space = vn.space.as_ref().map(|space| space.get_index());
    (space, vn.offset, vn.size)
}

fn content(block: &Block) -> (At, Vec<OpContent>, ExitContent) {
    let ops = block.ops.iter().map(|op| {
        let inputs = op.ins.iter().map(place).collect();
        (op.opc, op.out.as_ref().map(place), inputs)
    });
    let exit = match &block.exit {
        Exit::Jump(_) => (0, None, Vec::new()),
        Exit::Branch { cond, .. } => (1, Some(place(cond)), Vec::new()),
        Exit::Leave => (2, None, Vec::new()),
        Exit::Switch { on, cases, .. } => {
            let rows = cases.iter().map(|case| case.0).collect();
            (3, Some(place(on)), rows)
        }
    };
    (block.at, ops.collect(), exit)
}

fn equal_blocks(blocks: &[Block]) -> Vec<usize> {
    let mut numbers = BTreeMap::new();
    let mut class: Vec<usize> = blocks
        .iter()
        .map(|block| {
            let fresh = numbers.len();
            *numbers.entry(content(block)).or_insert(fresh)
        })
        .collect();
    let classes = numbers.len();
    drop(numbers);
    if classes == blocks.len() {
        return class;
    }

    // Blocks of one class have matching exit kinds and rows. A successor's
    // position distinguishes the arms of a branch, switch rows and the default.
    let mut incoming = vec![Vec::new(); blocks.len()];
    let mut by_slot = Vec::new();
    for (id, block) in blocks.iter().enumerate() {
        for (slot, &to) in block.exit.targets().into_iter().enumerate() {
            incoming[to].push((slot, id));
            if by_slot.len() == slot {
                by_slot.push(Vec::new());
            }
        }
    }

    // Each class occupies one slice. Marking a predecessor moves it to the
    // front of its slice, so splitting never scans the unmarked remainder.
    let mut members: Vec<_> = (0..blocks.len()).collect();
    members.sort_unstable_by_key(|&id| class[id]);
    let mut position = vec![0; blocks.len()];
    let mut groups = Vec::with_capacity(classes);
    for (pos, &id) in members.iter().enumerate() {
        position[id] = pos;
        if groups.len() == class[id] {
            groups.push(pos..pos);
        }
        groups[class[id]].end += 1;
    }

    let mut marked = vec![0; blocks.len()];
    let (mut slots, mut touched) = (Vec::new(), Vec::new());
    let mut next = 0;
    while next < groups.len() {
        // Collect the entire splitter before it can itself be split.
        for &to in &members[groups[next].clone()] {
            for &(slot, id) in &incoming[to] {
                if by_slot[slot].is_empty() {
                    slots.push(slot);
                }
                by_slot[slot].push(id);
            }
        }
        next += 1;
        for slot in slots.drain(..) {
            for id in by_slot[slot].drain(..) {
                let group = class[id];
                if marked[group] == 0 {
                    touched.push(group);
                }
                let front = groups[group].start + marked[group];
                let pos = position[id];
                members.swap(front, pos);
                position[members[pos]] = pos;
                position[id] = front;
                marked[group] += 1;
            }
            for group in touched.drain(..) {
                let range = &mut groups[group];
                let count = std::mem::take(&mut marked[group]);
                if count == range.len() {
                    continue;
                }
                // The larger half keeps its place in the queue. Only the
                // smaller half needs a new turn if the old class ran already.
                let middle = range.start + count;
                let small = if count <= range.len() / 2 {
                    std::mem::replace(&mut range.start, middle)..middle
                } else {
                    middle..std::mem::replace(&mut range.end, middle)
                };
                for &id in &members[small.clone()] {
                    class[id] = groups.len();
                }
                groups.push(small);
            }
        }
    }

    // Keep class numbers in first occurrence order.
    let mut first = vec![None; groups.len()];
    let mut fresh = 0;
    for id in &mut class {
        *id = *first[*id].get_or_insert_with(|| {
            fresh += 1;
            fresh - 1
        });
    }
    class
}

pub(super) fn merged(graph: Graph) -> Vec<Block> {
    let mut blocks = without_dead_ops(graph.blocks);
    let ends = past_empty_blocks(&blocks);
    for block in &mut blocks {
        let exit = std::mem::replace(&mut block.exit, Exit::Leave);
        block.exit = exit.map(|to| ends[to]);
    }
    let class = equal_blocks(&blocks);
    let mut numbers = BTreeMap::from([(class[ends[ENTRY]], ENTRY)]);
    let mut order = vec![ends[ENTRY]];
    let mut at = 0;
    while let Some(&id) = order.get(at) {
        for &to in blocks[id].exit.targets() {
            numbers.entry(class[to]).or_insert_with(|| {
                order.push(to);
                order.len() - 1
            });
        }
        at += 1;
    }
    order
        .into_iter()
        .map(|id| {
            let ops = std::mem::take(&mut blocks[id].ops);
            let exit = std::mem::replace(&mut blocks[id].exit, Exit::Leave);
            Block {
                at: blocks[id].at,
                ops,
                exit: exit.map(|to| numbers[&class[to]]),
            }
        })
        .collect()
}

fn chains(blocks: &[Block]) -> Vec<Vec<usize>> {
    let mut placed = vec![false; blocks.len()];
    let mut heads = vec![ENTRY];
    let mut chains = Vec::new();
    while let Some(head) = heads.pop() {
        let mut chain = Vec::new();
        let mut at = Some(head).filter(|&id| !placed[id]);
        while let Some(id) = at {
            placed[id] = true;
            chain.push(id);
            let follower = match &blocks[id].exit {
                Exit::Jump(to) => Some(*to),
                Exit::Branch { taken, other, .. } => {
                    heads.push(*taken);
                    heads.push(*other);
                    Some(*other)
                }
                Exit::Switch { cases, other, .. } => {
                    heads.extend(cases.iter().rev().map(|(_, to)| *to));
                    Some(*other)
                }
                Exit::Leave => None,
            };
            at = follower.filter(|&id| !placed[id]);
        }
        if !chain.is_empty() {
            chains.push(chain);
        }
    }
    chains
}

pub(super) struct Synthetic {
    pub ram: Rc<AddrSpace>,
    pub constants: Rc<AddrSpace>,
    pub flag: VarnodeData,
    pub base: u64,
}

impl Synthetic {
    fn branch(&self, to: u64) -> OverlayOp {
        OverlayOp {
            opc: CPUI_BRANCH,
            out: None,
            ins: vec![self.code(to)],
        }
    }

    fn code(&self, at: u64) -> VarnodeData {
        VarnodeData {
            space: Some(Rc::clone(&self.ram)),
            offset: at,
            size: self.ram.get_addr_size(),
        }
    }

    pub fn overlay(
        &self,
        entry: u64,
        blocks: &[Block],
        listing: impl Fn(u64) -> String,
    ) -> PcodeOverlay {
        let mut address = vec![0; blocks.len()];
        let mut at = self.base;
        for chain in chains(blocks) {
            for id in chain {
                address[id] = at;
                at += 1;
            }
            at += GAP - 1;
        }
        let mut overlay = PcodeOverlay::new(self.ram.get_index());
        let insn = |ops, mnemonic| OverlayInsn {
            ops,
            length: 1,
            mnemonic,
            body: String::new(),
        };
        overlay.insns.insert(
            entry,
            insn(vec![self.branch(address[ENTRY])], "deflattened".into()),
        );
        for (id, block) in blocks.iter().enumerate() {
            let copied = block.ops.iter().map(|op| OverlayOp {
                opc: op.opc,
                out: op.out.clone(),
                ins: op.ins.clone(),
            });
            let mut ops: Vec<OverlayOp> = copied.collect();
            let last = match &block.exit {
                Exit::Jump(to) => Some(*to),
                Exit::Branch { cond, taken, other } => {
                    ops.push(OverlayOp {
                        opc: CPUI_CBRANCH,
                        out: None,
                        ins: vec![self.code(address[*taken]), cond.clone()],
                    });
                    Some(*other)
                }
                Exit::Switch { on, cases, other } => {
                    for (row, to) in cases {
                        let row = VarnodeData {
                            space: Some(Rc::clone(&self.constants)),
                            offset: *row,
                            size: on.size,
                        };
                        ops.push(OverlayOp {
                            opc: CPUI_INT_EQUAL,
                            out: Some(self.flag.clone()),
                            ins: vec![on.clone(), row],
                        });
                        ops.push(OverlayOp {
                            opc: CPUI_CBRANCH,
                            out: None,
                            ins: vec![self.code(address[*to]), self.flag.clone()],
                        });
                    }
                    Some(*other)
                }
                Exit::Leave => None,
            };
            let falls_through = |to: usize| address[to] == address[id] + 1 && !ops.is_empty();
            if let Some(to) = last.filter(|&to| !falls_through(to)) {
                ops.push(self.branch(address[to]));
            }
            overlay
                .insns
                .insert(address[id], insn(ops, listing(block.at.0)));
        }
        overlay
    }
}

#[cfg(test)]
mod tests;
