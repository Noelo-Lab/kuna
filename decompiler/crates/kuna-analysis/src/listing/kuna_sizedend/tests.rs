use super::*;
use crate::listing::{DiscoveredFunction, FlowKind, FlowType, Insn, Reference};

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
    let edge = |from: u64, to: u64, kind| Reference { from, to, kind, op_index: None };
    let refs = insns.iter().flat_map(|i| {
        let kind = if i.flow.is_call { RefKind::Call } else { RefKind::Code };
        i.fall_through.map(|t| edge(i.addr, t, RefKind::Code)).into_iter().chain(i.flows.iter().map(move |&t| edge(i.addr, t, kind)))
    });
    let refs = crate::listing::kuna_compactrefs::ReferenceIndex::new(refs.collect());
    let mut l = Listing::from_partition(insns.into_iter().map(|i| (i.addr, i)).collect(), funcs, vec![(0, u64::MAX)]);
    l.refs = refs;
    l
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

fn image<'a>(known: &'a BTreeSet<u64>, bodies: &'a [(u64, u64)], markers: &'a [(u64, u8)]) -> Image<'a> {
    let literal = &|_: u64, operands: &str| crate::aif::kuna_poolentry::absolute_literal_target(operands);
    Image { known, bodies, wide: true, markers, literal }
}

fn run(insns: Vec<Insn>, entries: &[u64]) -> Result<u64, Guard> {
    let known: BTreeSet<u64> = [START, 0x400].into_iter().chain(entries.iter().copied()).collect();
    probe(&listing(insns, &[START, 0x400]), &image(&known, &[(START, END)], &[]), START, END)
}

/// The function after a symbol that ends in a call is an entry, also past padding.
#[test]
fn the_code_after_a_call_that_ends_a_sized_symbol_is_an_entry() {
    let after = [op(0x110), op(0x114), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(after).collect(), &[]), Ok(0x110));
    let padded = [nop(0x110), nop(0x114), op(0x118), ret(0x11c)];
    assert_eq!(run(body().into_iter().chain(padded).collect(), &[]), Ok(0x118));
}

/// A halt loop of one instruction, `b .`, branches to its own start.
#[test]
fn an_instruction_that_branches_to_itself_is_an_entry() {
    let after = insn(0x110, FlowKind::UnconditionalBranch, &[0x110]);
    assert_eq!(run(body().into_iter().chain([after]).collect(), &[]), Ok(0x110));
}

/// A branch in x86 bytes the walk did not decode refuses its target; the same bytes
/// inside a decoded instruction are no branch.
#[test]
fn an_undecoded_x86_branch_refuses_its_target() {
    let starts: BTreeSet<u64> = [0x110, 0x300].into();
    let jge = [0x90, 0x0f, 0x8d, 0x09, 0xff, 0xff, 0xff];
    let jmp = [0x90, 0x90, 0xe9, 0x09, 0xff, 0xff, 0xff];
    let none = listing(body(), &[START]);
    for code in [jge, jmp] {
        assert_eq!(undecoded_x86_branches(&none, 0x200, &code, &starts), vec![0x110]);
    }
    let inside = listing(vec![Insn { len: 7, ..op(0x200) }], &[]);
    assert!(undecoded_x86_branches(&inside, 0x200, &jge, &starts).is_empty());
    assert!(undecoded_x86_branches(&none, 0x201, &jge, &starts).is_empty(), "another target");
}

/// The literal pool of the symbol, outside its size, is no entry: a `$d` mapping
/// symbol covers it, or a PC-relative load of the symbol reads it.
#[test]
fn the_literal_pool_of_the_symbol_is_no_entry() {
    let after = || vec![nop(0x110), op(0x114), op(0x118), ret(0x11c)];
    let known = BTreeSet::from([START, 0x400]);
    let marked = |markers: &[(u64, u8)]| {
        let l = listing(body().into_iter().chain(after()).collect(), &[START, 0x400]);
        probe(&l, &image(&known, &[(START, END)], markers), START, END)
    };
    assert_eq!(marked(&[(START, b't')]), Ok(0x114));
    assert_eq!(marked(&[(START, b't'), (0x110, b'd'), (0x11c, b't')]), Err(Guard::Data));
    assert_eq!(marked(&[(START, b'x'), (0x110, b'd'), (0x114, b'x')]), Ok(0x114), "code after a pool");
    assert_eq!(marked(&[(START, b'a'), (0x114, b'a'), (0x114, b'd')]), Ok(0x114), "an empty data run");
    let loads = |mnemonic: &str, operands: &str| {
        let mut code = body();
        code[1] = text(op(0x104), mnemonic, operands);
        run(code.into_iter().chain(after()).collect(), &[])
    };
    assert_eq!(loads("ldr", "r0,[0x110]"), Err(Guard::Data), "the fill");
    assert_eq!(loads("ldr", "r0,[0x114]"), Err(Guard::Data), "the candidate");
    assert_eq!(loads("vldr.64", "d0,[0x118]"), Err(Guard::Data), "its flow");
    assert_eq!(loads("ldr", "x0,0x114"), Err(Guard::Data), "AArch64");
    assert_eq!(loads("ldr", "x0,0x11a"), Err(Guard::Data), "inside an instruction");
    assert_eq!(loads("ldr", "r0,[0x120]"), Ok(0x114), "past it");
    assert_eq!(loads("ldr", "r0,[r1,#0x114]"), Ok(0x114), "a register base");
    assert_eq!(loads("adr", "x0,0x114"), Ok(0x114), "its address, not its bytes");
}

/// Code another function branches to is that function's out-of-line block; a loop
/// back to its own first instruction and a call to it are not such a branch.
#[test]
fn code_another_function_branches_to_is_no_entry() {
    let with = |block: Vec<Insn>, owner: Insn| {
        let next = [op(0x200), owner, ret(0x208)];
        run(body().into_iter().chain(block).chain(next).collect(), &[0x200])
    };
    let block = || vec![op(0x110), insn(0x114, FlowKind::UnconditionalBranch, &[0x400])];
    assert_eq!(with(block(), op(0x204)), Ok(0x110));
    assert_eq!(with(block(), insn(0x204, FlowKind::Call, &[0x110])), Ok(0x110));
    assert_eq!(with(block(), insn(0x204, FlowKind::ConditionalBranch, &[0x110])), Err(Guard::Entered));
    let jump = || insn(0x204, FlowKind::UnconditionalBranch, &[0x110]);
    assert_eq!(with(block(), jump()), Ok(0x110), "a function without a frame tail-calls it");
    let jmp = |to| text(insn(0x204, FlowKind::UnconditionalBranch, &[to]), "JMP", "");
    assert_eq!(with(block(), jmp(0x110)), Ok(0x110), "x86, to a 16-byte boundary");
    let packed = vec![nop(0x110), op(0x114), insn(0x118, FlowKind::UnconditionalBranch, &[0x400])];
    assert_eq!(with(packed, jmp(0x114)), Err(Guard::Entered), "x86, to a packed piece");
    let back = vec![op(0x110), insn(0x114, FlowKind::UnconditionalBranch, &[0x204])];
    assert_eq!(with(back, insn(0x204, FlowKind::ConditionalBranch, &[0x110])), Err(Guard::Entered), "it returns there");
    let mut own = body();
    own[0] = insn(0x100, FlowKind::ConditionalBranch, &[0x110]);
    assert_eq!(run(own.into_iter().chain(block()).collect(), &[]), Err(Guard::Entered), "the symbol's own block");
    let framed = |before: Insn| {
        let owner = [text(op(0x200), "PUSH", "RBX"), before, insn(0x208, FlowKind::UnconditionalBranch, &[0x110])];
        run(body().into_iter().chain(block()).chain(owner).collect(), &[0x200])
    };
    assert_eq!(framed(op(0x204)), Err(Guard::Entered), "a jump from inside a frame");
    assert_eq!(framed(text(op(0x204), "POP", "RBX")), Ok(0x110), "a tail call");
    assert_eq!(framed(text(op(0x204), "daddiu", "t9,t9,-0x5270")), Ok(0x110), "a MIPS tail call");
    let looped = vec![op(0x110), insn(0x114, FlowKind::ConditionalBranch, &[0x110]), ret(0x118)];
    assert_eq!(with(looped, op(0x204)), Ok(0x110));
}

/// Nothing decoded after the symbol, or an entry already there, adds nothing.
#[test]
fn undecoded_or_known_code_is_left_alone() {
    assert_eq!(run(body(), &[]), Err(Guard::NotDecoded));
    let after = [op(0x110), ret(0x114)];
    assert_eq!(run(body().into_iter().chain(after.clone()).collect(), &[0x110]), Err(Guard::Known));
    let l = listing(body().into_iter().chain(after).collect(), &[START]);
    let known = BTreeSet::from([START]);
    let inside = probe(&l, &image(&known, &[(START, END), (0x10c, 0x118)], &[]), START, END);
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
    let short = [text(op(0x110), "c.nop", ""), op(0x114), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(short).collect(), &[]), Ok(0x114), "RISC-V's two-byte nop");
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
        ("c.addi", "sp,-0x20"),
        ("c.addi16sp", "sp,-0x90"),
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

/// An exception cleanup of another function opens on that function's registers.
#[test]
fn code_that_reads_a_register_it_never_saved_is_no_entry() {
    let cleanup = [text(op(0x110), "MOV", "RDI,qword ptr [RBX]"), ret(0x114)];
    assert_eq!(run(body().into_iter().chain(cleanup).collect(), &[]), Err(Guard::Inherits));
    let args = [text(op(0x110), "SUB", "ESP,0xc"), text(op(0x114), "MOV", "EBX,EDI"), ret(0x118)];
    let narrow = listing(body().into_iter().chain(args).collect(), &[START, 0x400]);
    let known = BTreeSet::from([START, 0x400]);
    let i386 = Image { wide: false, ..image(&known, &[(START, END)], &[]) };
    assert_eq!(probe(&narrow, &i386, START, END), Err(Guard::Inherits), "room for an argument");
    let stored = [text(op(0x110), "SUB", "RSP,0x18"), text(op(0x114), "MOV", "qword ptr [RSP + 0x10],RBX"), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(stored).collect(), &[]), Ok(0x110));
    let saved = [text(op(0x110), "PUSH", "RBX"), text(op(0x114), "MOV", "RBX,RDI"), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(saved).collect(), &[]), Ok(0x110));
    let called = [text(insn(0x110, FlowKind::Call, &[0x400]), "CALL", "0x400"), text(op(0x114), "MOV", "RBX,RAX"), ret(0x118)];
    assert_eq!(run(body().into_iter().chain(called).collect(), &[]), Ok(0x110), "after a call nothing is said");
}
