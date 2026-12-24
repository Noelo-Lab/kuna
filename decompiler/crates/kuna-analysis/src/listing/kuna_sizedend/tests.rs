use super::*;
use crate::listing::{DiscoveredFunction, FlowKind, FlowType, Insn};

/// A sized symbol `[0x100, 0x110)` of 4-byte instructions, the code after it at 0x110.
const START: u64 = 0x100;
const END: u64 = 0x110;

fn insn(addr: u64, kind: FlowKind, flows: &[u64]) -> Insn {
    let falls = matches!(kind, FlowKind::Fallthrough | FlowKind::ConditionalBranch | FlowKind::Call);
    Insn {
        addr,
        len: 4,
        call_count: if kind == FlowKind::Call { flows.len() as u32 } else { 0 },
        fall_through: falls.then_some(addr + 4),
        flow: FlowType {
            kind,
            is_call: kind == FlowKind::Call,
            is_jump: matches!(kind, FlowKind::UnconditionalBranch | FlowKind::ConditionalBranch),
            is_terminal: kind == FlowKind::Return,
            is_conditional: kind == FlowKind::ConditionalBranch,
            has_fallthrough: falls,
            ..Default::default()
        },
        flows: flows.to_vec(),
        mnemonic: String::new().into(),
        operands: String::new(),
        pcode: None,
    }
}

fn op(addr: u64) -> Insn {
    insn(addr, FlowKind::Fallthrough, &[])
}

fn ret(addr: u64) -> Insn {
    insn(addr, FlowKind::Return, &[])
}

fn nop(addr: u64) -> Insn {
    Insn { mnemonic: String::from("nop").into(), ..op(addr) }
}

fn listing(insns: Vec<Insn>, entries: &[u64]) -> Listing {
    let funcs = entries
        .iter()
        .map(|&entry| {
            let f = DiscoveredFunction { entry, name: None, from_symbol: false, has_no_return: false, call_fixup: None };
            (entry, f)
        })
        .collect();
    Listing::from_partition(insns.into_iter().map(|i| (i.addr, i)).collect(), funcs, vec![(0, u64::MAX)])
}

/// The symbol's body: an early return, then a call that falls through into `END`.
fn body() -> Vec<Insn> {
    vec![
        insn(0x100, FlowKind::ConditionalBranch, &[0x10c]),
        op(0x104),
        ret(0x108),
        insn(0x10c, FlowKind::Call, &[0x400]),
    ]
}

fn run(insns: Vec<Insn>, entries: &[u64]) -> Result<u64, Guard> {
    let known: BTreeSet<u64> = [START, 0x400].into_iter().chain(entries.iter().copied()).collect();
    probe(&listing(insns, &[START, 0x400]), &known, &[(START, END)], START, END, true)
}

/// The function after a symbol that ends in a call is an entry, also past padding.
#[test]
fn the_code_after_a_call_that_ends_a_sized_symbol_is_an_entry() {
    let after = [op(0x110), op(0x114), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(after.clone()).collect(), &[]), Ok(0x110));
    let padded = [nop(0x110), nop(0x114), op(0x118), ret(0x11c)];
    assert_eq!(run(body().into_iter().chain(padded).collect(), &[]), Ok(0x118));
    let mut tail = body();
    tail[0] = insn(0x100, FlowKind::ConditionalBranch, &[0x110]);
    assert_eq!(run(tail.into_iter().chain(after).collect(), &[]), Ok(0x110), "a branch to it is a tail call");
}

/// Nothing decoded after the symbol, or an entry already there, adds nothing.
#[test]
fn undecoded_or_known_code_is_left_alone() {
    assert_eq!(run(body(), &[]), Err(Guard::NotDecoded));
    let after = [op(0x110), ret(0x114)];
    assert_eq!(run(body().into_iter().chain(after.clone()).collect(), &[0x110]), Err(Guard::Known));
    let l = listing(body().into_iter().chain(after).collect(), &[START]);
    let inside = probe(&l, &BTreeSet::from([START]), &[(START, END), (0x10c, 0x118)], START, END, true);
    assert_eq!(inside, Err(Guard::Known), "inside another sized symbol");
}

/// A last instruction that runs on into the end, a branch into the code after it,
/// and code that returns into the body each mean the code is the symbol's own.
#[test]
fn code_the_symbol_reaches_as_its_own_is_no_entry() {
    let after = [op(0x110), op(0x114), ret(0x118)];
    let mut run_in = body();
    run_in[3] = op(0x10c);
    assert_eq!(run(run_in.into_iter().chain(after.clone()).collect(), &[]), Err(Guard::RunIn));
    let mut overrun = body();
    overrun[0] = insn(0x100, FlowKind::ConditionalBranch, &[0x114]);
    assert_eq!(run(overrun.into_iter().chain(after).collect(), &[]), Err(Guard::Overrun));
    let back = [op(0x110), insn(0x114, FlowKind::UnconditionalBranch, &[0x108])];
    assert_eq!(run(body().into_iter().chain(back).collect(), &[]), Err(Guard::RunsBack));
}

fn text(i: Insn, mnemonic: &str, operands: &str) -> Insn {
    Insn { mnemonic: String::from(mnemonic).into(), operands: operands.into(), ..i }
}

/// A zero word and a short jump over fill are fill too.
#[test]
fn zero_words_and_jumps_over_fill_are_fill() {
    let zero = [text(op(0x110), "udf", "0x0"), op(0x114), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(zero).collect(), &[]), Ok(0x114));
    let hop = [insn(0x110, FlowKind::UnconditionalBranch, &[0x120]), op(0x120), ret(0x124)];
    assert_eq!(run(body().into_iter().chain(hop.clone()).collect(), &[0x120]), Err(Guard::Known));
    let far = [insn(0x110, FlowKind::UnconditionalBranch, &[0x200]), op(0x200), ret(0x204)];
    assert_eq!(run(body().into_iter().chain(far).collect(), &[0x200]), Ok(0x110), "a long jump is code");
}

/// Zero bytes on x86 align a table, not code.
#[test]
fn a_table_after_zero_bytes_is_no_entry() {
    let table = [nop(0x110), text(op(0x114), "ADD", "byte ptr [RAX],AL"), op(0x118), ret(0x11c)];
    assert_eq!(run(body().into_iter().chain(table).collect(), &[]), Err(Guard::Data));
}

/// GNU ld's jump over a page of its own stubs is no function.
#[test]
fn a_jump_over_linker_stubs_is_no_entry() {
    let jump = |to| [text(insn(0x110, FlowKind::UnconditionalBranch, &[to]), "b", ""), ret(to)];
    assert_eq!(run(body().into_iter().chain(jump(0x1110)).collect(), &[0x1110]), Err(Guard::Stubs));
    assert_eq!(run(body().into_iter().chain(jump(0x1114)).collect(), &[0x1114]), Ok(0x110), "a thunk");
}

/// Code that tears down a frame it never built is the symbol's own epilogue.
#[test]
fn an_epilogue_after_a_returning_call_is_no_entry() {
    let tail = [text(op(0x110), "add", "r0, r0, r1"), text(ret(0x114), "pop", "{r4, pc}")];
    assert_eq!(run(body().into_iter().chain(tail).collect(), &[]), Err(Guard::Epilogue));
    let framed = [text(op(0x110), "push", "{r4, lr}"), op(0x114), text(ret(0x118), "pop", "{r4, pc}")];
    assert_eq!(run(body().into_iter().chain(framed).collect(), &[]), Ok(0x110));
}

/// The frame spellings of the targets the guard reads.
#[test]
fn frame_effects_follow_the_disassembly() {
    let build = [
        ("push", "{r4, lr}"),
        ("stp", "x29, x30, [sp, #-0x10]!"),
        ("sub", "sp, sp, #0x170"),
        ("PUSH", "RBP"),
        ("SUB", "RSP,0x28"),
        ("stwu", "r1,-0x20(r1)"),
        ("addiu", "sp,sp,-0x20"),
    ];
    let restore = [
        ("pop", "{r4, pc}"),
        ("ldp", "x29, x30, [sp], #0x10"),
        ("add", "sp, sp, #0x20"),
        ("ADD", "RSP,0x28"),
        ("LEAVE", ""),
        ("addi", "r1,r1,0x20"),
        ("addiu", "sp,sp,0x20"),
    ];
    for (m, o) in build {
        assert_eq!(frame_effect(m, o), Some(Frame::Build), "{m} {o}");
    }
    for (m, o) in restore {
        assert_eq!(frame_effect(m, o), Some(Frame::Restore), "{m} {o}");
    }
    for (m, o) in [("add", "x29, sp, #0x10"), ("mov", "x29, sp"), ("ldr", "x0, [sp, #8]"), ("add", "r0, r0, r1")] {
        assert_eq!(frame_effect(m, o), None, "{m} {o}");
    }
}
