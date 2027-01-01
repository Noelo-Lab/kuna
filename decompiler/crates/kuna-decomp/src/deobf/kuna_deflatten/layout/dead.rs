use std::collections::BTreeMap;

use kuna_num::opcodes::OpCode::*;
use kuna_num::pcoderaw::VarnodeData;

use super::super::super::kuna_symemu::{classify_space, RawOp, Space};
use super::super::walk::{Block, Exit};

type Byte = (bool, u64);

#[derive(Clone, PartialEq, Eq)]
struct Live(Vec<u64>);

impl Live {
    fn none(bytes: usize) -> Self {
        Live(vec![0; bytes.div_ceil(64)])
    }

    fn all(bytes: usize) -> Self {
        Live(vec![u64::MAX; bytes.div_ceil(64)])
    }

    fn add(&mut self, other: &Live) {
        for (word, more) in self.0.iter_mut().zip(&other.0) {
            *word |= more;
        }
    }
}

struct Bytes(BTreeMap<Byte, usize>);

fn bytes_of(vn: &VarnodeData) -> impl Iterator<Item = Byte> {
    let temporary = match vn.space.as_ref().map(classify_space) {
        Some(Space::Register) => Some(false),
        Some(Space::Unique) => Some(true),
        _ => None,
    };
    let bytes = vn.offset..vn.offset + vn.size as u64;
    temporary
        .into_iter()
        .flat_map(move |t| bytes.clone().map(move |byte| (t, byte)))
}

impl Bytes {
    fn used_in(blocks: &[Block]) -> Self {
        let ops = blocks.iter().flat_map(|block| &block.ops);
        let named = ops.flat_map(|op| op.ins.iter().chain(&op.out));
        let decided = blocks.iter().filter_map(|block| match &block.exit {
            Exit::Branch { cond, .. } => Some(cond),
            Exit::Switch { on, .. } => Some(on),
            Exit::Jump(_) | Exit::Leave => None,
        });
        let mut numbers = BTreeMap::new();
        for byte in named.chain(decided).flat_map(bytes_of) {
            let fresh = numbers.len();
            numbers.entry(byte).or_insert(fresh);
        }
        Bytes(numbers)
    }

    fn numbers<'a>(&'a self, vn: &VarnodeData) -> impl Iterator<Item = usize> + 'a {
        bytes_of(vn).filter_map(|byte| self.0.get(&byte).copied())
    }

    fn is_live(&self, live: &Live, vn: &VarnodeData) -> bool {
        let mut numbers = self.numbers(vn);
        numbers.any(|number| live.0[number / 64] >> (number % 64) & 1 == 1)
    }

    fn set(&self, live: &mut Live, vn: &VarnodeData) {
        for number in self.numbers(vn) {
            live.0[number / 64] |= 1 << (number % 64);
        }
    }

    fn clear(&self, live: &mut Live, vn: &VarnodeData) {
        for number in self.numbers(vn) {
            live.0[number / 64] &= !(1 << (number % 64));
        }
    }

    fn after(&self, block: &Block, before: &[Live]) -> Live {
        let mut live = match &block.exit {
            Exit::Leave => return Live::all(self.0.len()),
            _ => Live::none(self.0.len()),
        };
        for &to in block.exit.targets() {
            live.add(&before[to]);
        }
        match &block.exit {
            Exit::Branch { cond, .. } => self.set(&mut live, cond),
            Exit::Switch { on, .. } => self.set(&mut live, on),
            Exit::Jump(_) | Exit::Leave => {}
        }
        live
    }

    fn is_needed(&self, live: &mut Live, op: &RawOp) -> bool {
        match (op.opc, &op.out) {
            (CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER | CPUI_RETURN | CPUI_BRANCHIND, _) => {
                *live = Live::all(self.0.len());
                return true;
            }
            (_, Some(out)) if bytes_of(out).next().is_some() => {
                if !self.is_live(live, out) {
                    return false;
                }
                self.clear(live, out);
            }
            _ => {}
        }
        for vn in &op.ins {
            self.set(live, vn);
        }
        true
    }
}

pub(in super::super) fn without_dead_ops(mut blocks: Vec<Block>) -> Vec<Block> {
    let bytes = Bytes::used_in(&blocks);
    let mut before = vec![Live::none(bytes.0.len()); blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (id, block) in blocks.iter().enumerate().rev() {
            let mut live = bytes.after(block, &before);
            for op in block.ops.iter().rev() {
                bytes.is_needed(&mut live, op);
            }
            if before[id] != live {
                before[id] = live;
                changed = true;
            }
        }
    }
    for block in &mut blocks {
        let mut live = bytes.after(block, &before);
        let needed = block
            .ops
            .iter()
            .rev()
            .map(|op| bytes.is_needed(&mut live, op));
        let needed: Vec<bool> = needed.collect();
        let mut needed = needed.into_iter().rev();
        block.ops.retain(|_| needed.next().unwrap_or(true));
    }
    blocks
}

#[cfg(test)]
mod tests;
