use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode::{CPUI_BRANCH, CPUI_CBRANCH};
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::kuna_pcodeoverlay::{OverlayInsn, OverlayOp, PcodeOverlay};

use super::walk::{Block, Exit, Graph};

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

fn equal_blocks(blocks: &[Block]) -> Vec<usize> {
    let shape = |block: &Block| {
        let exit = match block.exit {
            Exit::Jump(_) => 0,
            Exit::Branch { .. } => 1,
            Exit::Leave => 2,
        };
        (block.at, block.ops.len(), exit)
    };
    let mut numbers = BTreeMap::new();
    let mut class: Vec<usize> = blocks
        .iter()
        .map(|block| {
            let fresh = numbers.len();
            *numbers.entry(shape(block)).or_insert(fresh)
        })
        .collect();
    let mut classes = numbers.len();
    loop {
        let mut numbers = BTreeMap::new();
        let refined: Vec<usize> = blocks
            .iter()
            .enumerate()
            .map(|(id, block)| {
                let targets: Vec<usize> = block
                    .exit
                    .targets()
                    .into_iter()
                    .map(|&to| class[to])
                    .collect();
                let fresh = numbers.len();
                *numbers.entry((class[id], targets)).or_insert(fresh)
            })
            .collect();
        class = refined;
        if numbers.len() == classes {
            return class;
        }
        classes = numbers.len();
    }
}

pub(super) fn merged(graph: Graph) -> Vec<Block> {
    let mut blocks = graph.blocks;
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
