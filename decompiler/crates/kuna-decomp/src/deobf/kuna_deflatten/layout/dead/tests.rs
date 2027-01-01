use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;

use super::*;

fn register(offset: u64, size: u32) -> VarnodeData {
    thread_local! {
        static SPACE: Rc<AddrSpace> = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, 0, 0, 0,
        ));
    }
    VarnodeData {
        space: Some(SPACE.with(Rc::clone)),
        offset,
        size,
    }
}

fn op(opc: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> RawOp {
    RawOp { opc, out, ins }
}

fn block(ops: Vec<RawOp>, exit: Exit<usize>) -> Block {
    Block {
        at: (0, 0),
        ops,
        exit,
    }
}

fn kept(blocks: Vec<Block>) -> Vec<usize> {
    let blocks = without_dead_ops(blocks);
    blocks.iter().map(|block| block.ops.len()).collect()
}

fn copy(to: u64, from: u64) -> RawOp {
    op(CPUI_COPY, Some(register(to, 8)), vec![register(from, 8)])
}

fn finish() -> Block {
    block(
        vec![op(CPUI_RETURN, None, vec![register(0, 8)])],
        Exit::Leave,
    )
}

#[test]
fn value_replaced_before_it_is_read_is_dropped() {
    let blocks = vec![
        block(vec![copy(8, 16), copy(8, 24)], Exit::Jump(1)),
        block(vec![copy(0, 8)], Exit::Jump(2)),
        finish(),
    ];
    assert_eq!(kept(blocks), [1, 1, 1]);
}

#[test]
fn register_the_caller_may_read_is_kept_though_nothing_here_reads_it() {
    let end = op(CPUI_RETURN, None, vec![register(40, 8)]);
    let blocks = vec![block(vec![copy(0, 8), copy(0, 16), end], Exit::Leave)];
    assert_eq!(kept(blocks), [2]);
}

#[test]
fn value_read_only_around_a_loop_is_kept() {
    let choose = |taken, other| Exit::Branch {
        cond: register(32, 1),
        taken,
        other,
    };
    let blocks = vec![
        block(vec![copy(0, 8)], choose(1, 2)),
        block(vec![copy(8, 16)], Exit::Jump(0)),
        finish(),
    ];
    assert_eq!(kept(blocks), [1, 1, 1]);
}

#[test]
fn part_of_a_register_still_read_keeps_the_whole_value() {
    let low = op(CPUI_COPY, Some(register(8, 4)), vec![register(16, 4)]);
    let read_high = op(CPUI_COPY, Some(register(0, 4)), vec![register(12, 4)]);
    let blocks = vec![
        block(vec![copy(8, 24), low], Exit::Jump(1)),
        block(vec![read_high], Exit::Jump(2)),
        finish(),
    ];
    assert_eq!(kept(blocks), [2, 1, 1]);
}

#[test]
fn calls_and_stores_are_kept_with_what_they_may_read() {
    let call = op(CPUI_CALL, None, vec![register(40, 8)]);
    let store = op(
        CPUI_STORE,
        None,
        vec![register(40, 8), register(16, 8), register(24, 8)],
    );
    let blocks = vec![
        block(vec![copy(8, 16), call, copy(24, 0), store], Exit::Jump(1)),
        block(vec![copy(8, 0), copy(24, 0)], Exit::Jump(2)),
        finish(),
    ];
    assert_eq!(kept(blocks), [4, 2, 1]);
}
