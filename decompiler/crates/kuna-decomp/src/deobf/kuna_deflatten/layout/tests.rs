use std::time::{Duration, Instant};

use kuna_num::opcodes::OpCode::CPUI_COPY;

use super::super::super::kuna_symemu::RawOp;
use super::*;

fn block(exit: Exit<usize>, empty: bool) -> Block {
    let copy = || RawOp {
        opc: CPUI_COPY,
        out: None,
        ins: Vec::new(),
    };
    Block {
        at: (0x1000, 0),
        ops: if empty { Vec::new() } else { vec![copy()] },
        exit,
    }
}

fn empty_jumps(targets: impl IntoIterator<Item = usize>) -> Vec<Block> {
    let jump = |to| block(Exit::Jump(to), true);
    targets.into_iter().map(jump).collect()
}

#[test]
fn empty_blocks_lead_to_the_block_that_ends_their_chain() {
    let mut blocks = empty_jumps([2, 3, 1, 0, 1, 6, 0]);
    blocks[3] = block(Exit::Jump(0), false);
    blocks[6] = block(Exit::Leave, true);
    assert_eq!(past_empty_blocks(&blocks), [3, 3, 3, 3, 3, 6, 6]);
}

#[test]
fn copies_with_other_operations_or_other_cases_stay_apart() {
    let on = |size| VarnodeData {
        space: None,
        offset: 0,
        size,
    };
    let choice = |row| {
        let exit = Exit::Switch {
            on: on(4),
            cases: vec![(row, 5)],
            other: 5,
        };
        block(exit, true)
    };
    let mut blocks: Vec<Block> = [1, 2, 1].map(choice).into_iter().collect();
    blocks.push(block(Exit::Jump(5), false));
    blocks.push(block(Exit::Jump(5), false));
    blocks[4].ops[0].out = Some(on(8));
    blocks.push(block(Exit::Leave, true));
    let class = equal_blocks(&blocks);
    assert_eq!(class[0], class[2]);
    assert_ne!(class[0], class[1]);
    assert_ne!(class[3], class[4]);
}

#[test]
fn a_cycle_of_empty_blocks_is_entered_and_not_left() {
    let into_the_cycle = empty_jumps([1, 2, 3, 4, 2, 1, 4]);
    assert_eq!(past_empty_blocks(&into_the_cycle), [2, 2, 2, 3, 4, 2, 4]);
    let cycle_first = empty_jumps([1, 2, 0, 1, 3, 5]);
    assert_eq!(past_empty_blocks(&cycle_first), [0, 1, 2, 1, 1, 5]);
}

#[test]
fn a_long_chain_of_empty_blocks_is_walked_once() {
    const BLOCKS: usize = 40_000;
    let mut blocks = empty_jumps(1..=BLOCKS);
    blocks.push(block(Exit::Leave, false));
    let start = Instant::now();
    let ends = past_empty_blocks(&blocks);
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(ends, vec![BLOCKS; BLOCKS + 1]);
}
