//! A project export carries the control-flow graph each decompile followed, at
//! the level of its machine instructions (`kuna_decomp::kuna_flowgraph`).
//! `scale` in `checked_arith_x86_64` checks two operations for overflow, each
//! with a conditional branch over a `ud1` trap; `llvm-objdump -d` (LLVM 22.1)
//! decodes it as the instructions below.
use kuna_base::address::Address;
use kuna_console::engine::{bootstrap_from_object, ArmIsa, ConsoleProgram};
use kuna_console::project::decompile_export_targets;
use kuna_decomp::decompile_drive::build_and_follow_flow;
use kuna_decomp::kuna_flowgraph::{self, EdgeKind, Exit, FlowBlock, FlowGraph, Watch};
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// `scale`'s instructions as `llvm-objdump -d` decodes them, `(address,
/// length)`, up to its `ret` (the `nop` after it is padding).
const SCALE: [(u64, u32); 23] = [
    (0x100_1200, 1), // push rbp
    (0x100_1201, 3), // mov rbp, rsp
    (0x100_1204, 3), // mov dword ptr [rbp - 0x4], edi
    (0x100_1207, 3), // mov dword ptr [rbp - 0x8], esi
    (0x100_120a, 3), // mov eax, dword ptr [rbp - 0x4]
    (0x100_120d, 4), // imul eax, dword ptr [rbp - 0x8]
    (0x100_1211, 3), // mov dword ptr [rbp - 0xc], eax
    (0x100_1214, 3), // seto al
    (0x100_1217, 2), // xor al, -0x1
    (0x100_1219, 2), // test al, 0x1
    (0x100_121b, 2), // jne 0x1001222
    (0x100_121d, 5), // ud1 eax, dword ptr [eax + 0xc]
    (0x100_1222, 3), // mov eax, dword ptr [rbp - 0xc]
    (0x100_1225, 2), // inc eax
    (0x100_1227, 3), // mov dword ptr [rbp - 0x10], eax
    (0x100_122a, 3), // seto al
    (0x100_122d, 2), // xor al, -0x1
    (0x100_122f, 2), // test al, 0x1
    (0x100_1231, 2), // jne 0x1001237
    (0x100_1233, 4), // ud1 eax, dword ptr [eax]
    (0x100_1237, 3), // mov eax, dword ptr [rbp - 0x10]
    (0x100_123a, 1), // pop rbp
    (0x100_123b, 1), // ret
];

fn block(start: u64, end: u64, edges: &[(u64, EdgeKind)], exit: Option<Exit>) -> FlowBlock {
    FlowBlock { start, end, edges: edges.iter().map(|&(to, kind)| (to, Some(kind))).collect(), exit }
}

#[test]
fn an_export_carries_each_functions_flow_graph_by_instruction() {
    let root = repo_root();
    let specs = vec![root.join("specs").to_str().unwrap().to_string()];
    let binary = root.join("decompiler/crates/kuna-analysis/tests/fixtures/checked_arith_x86_64");
    let mut prog = bootstrap_from_object(binary.to_str().unwrap(), "", &specs)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");
    let targets = prog.function_entries_executable();
    // Nothing is kept until this thread asks.
    let unasked = decompile_export_targets(&mut prog, targets.clone());
    assert!(!unasked.is_empty() && unasked.iter().all(|r| r.flow.is_none()));
    kuna_flowgraph::keep(true);
    let results = decompile_export_targets(&mut prog, targets);
    kuna_flowgraph::keep(false);
    let codes = |results: &[kuna_console::project::FuncResult]| {
        results.iter().map(|r| r.code.clone()).collect::<Vec<_>>()
    };
    assert_eq!(codes(&unasked), codes(&results), "keeping the graphs changes no C");
    let scale = results.iter().find(|r| r.name == "scale").expect("scale is exported");
    let graph: &FlowGraph = scale.flow.as_deref().expect("scale's flow has a graph");
    assert_eq!(graph.instructions, SCALE);
    // Each `jne` ends a block, taken to the code after the trap and not taken
    // into the trap, which leaves the function.
    let trap = Some(Exit::Halt);
    assert_eq!(
        graph.blocks,
        [
            block(
                0x100_1200,
                0x100_121d,
                &[(0x100_121d, EdgeKind::False), (0x100_1222, EdgeKind::True)],
                None
            ),
            block(0x100_121d, 0x100_1222, &[], trap),
            block(
                0x100_1222,
                0x100_1233,
                &[(0x100_1233, EdgeKind::False), (0x100_1237, EdgeKind::True)],
                None
            ),
            block(0x100_1233, 0x100_1237, &[], trap),
            block(0x100_1237, 0x100_123c, &[], Some(Exit::Return)),
        ]
    );
    // `_start` calls `scale`: a call ends no block.
    let start = results.iter().find(|r| r.name == "_start").expect("_start is exported");
    let graph = start.flow.as_deref().expect("_start's flow has a graph");
    assert_eq!(graph.blocks, [block(0x100_1240, 0x100_1255, &[], Some(Exit::Return))]);
}

/// Runs `run` on a raw image of `language` loaded at `base`, with `entries`,
/// and on the address of `base`; an ARM image is Thumb.
fn on_raw_image<T>(
    language: &str,
    bytes: &[u8],
    base: u64,
    entries: &[u64],
    run: impl FnOnce(&mut ConsoleProgram, Address) -> T,
) -> T {
    let path = crate::common::scratch_file("flow-graph", "bin");
    std::fs::write(&path, bytes).unwrap();
    let mut prog = kuna_console::engine::bootstrap_from_raw(
        path.to_str().unwrap(),
        language,
        base,
        entries,
        language.starts_with("ARM").then_some(ArmIsa::Thumb),
        &[repo_root().join("specs").to_string_lossy().into_owned()],
    )
    .unwrap();
    prog.commit_pending_analysis().unwrap();
    let space = prog.arch().manage().get_default_code_space().unwrap().clone();
    kuna_flowgraph::keep(true);
    let ran = run(&mut prog, Address::new(space, base));
    kuna_flowgraph::keep(false);
    std::fs::remove_file(path).unwrap();
    ran
}

const X86_64: &str = "x86:LE:64:default:gcc";

/// Follows flow over a raw x86-64 image loaded at `base`, with `entries`.
fn raw_flow(bytes: &[u8], base: u64, entries: &[u64]) -> kuna_decomp::funcdata::Funcdata {
    on_raw_image(X86_64, bytes, base, entries, |prog, entry| {
        build_and_follow_flow(prog.arch_mut(), "f", entry, 0).unwrap()
    })
}

/// A decompile that fails after its flow drops the `Funcdata` that holds the
/// graph. A watch on the function has it still, and a watch on another function
/// has nothing.
#[test]
fn a_watch_keeps_the_flow_of_a_function_whose_funcdata_is_gone() {
    // 0x1000: push rbp; pop rbp; ret | 0x1003: ret
    on_raw_image(X86_64, &[0x55, 0x5d, 0xc3, 0xc3], 0x1000, &[0x1000, 0x1003], |prog, entry| {
        let space = prog.arch().manage().get_default_code_space().unwrap().clone();
        let watch = Watch::of(entry.clone());
        assert_eq!(watch.followed(), None, "no flow was followed yet");
        drop(build_and_follow_flow(prog.arch_mut(), "f", entry.clone(), 0).unwrap());
        let graph = watch.followed().expect("the watch has the graph");
        assert_eq!(graph.instructions, [(0x1000, 1), (0x1001, 1), (0x1002, 1)]);
        drop(watch);

        let other = Watch::of(Address::new(space, 0x1003));
        drop(build_and_follow_flow(prog.arch_mut(), "f", entry, 0).unwrap());
        assert_eq!(other.followed(), None, "the flow was another function's");
    });
}

/// `call rax`, which flow does not know returns, then two `nop`s of padding
/// and the next function at 0x1005: flow stops at that entry with a halt on
/// the last `nop`, and the graph keeps the padding the flow decoded.
#[test]
fn a_fall_through_cut_after_padding_keeps_its_graph() {
    // push rbp; call rax; nop; nop | 0x1005: xor eax, eax; ret
    let fd = raw_flow(&[0x55, 0xff, 0xd0, 0x90, 0x90, 0x31, 0xc0, 0xc3], 0x1000, &[0x1000, 0x1005]);
    let graph = fd.flow_graph().expect("the flow reads as instructions");
    assert_eq!(graph.instructions, [(0x1000, 1), (0x1001, 2), (0x1003, 1), (0x1004, 1)]);
    assert_eq!(graph.blocks, [block(0x1000, 0x1005, &[], Some(Exit::Halt))]);

    // With no padding, the halt ends the call's own p-code: 0x1003: xor eax, eax; ret
    let fd = raw_flow(&[0x55, 0xff, 0xd0, 0x31, 0xc0, 0xc3], 0x1000, &[0x1000, 0x1003]);
    let graph = fd.flow_graph().expect("the flow reads as instructions");
    assert_eq!(graph.instructions, [(0x1000, 1), (0x1001, 2)]);
    assert_eq!(graph.blocks, [block(0x1000, 0x1003, &[], Some(Exit::Halt))]);
}

/// `jmp rax` at 0x2008 reaches 0x200a, 0x2018 and, after `mov rax, rcx`, the
/// caller's return address, which flow plants as a RETURN one byte past the
/// jump. Instructions as `llvm-objdump -d` decodes the assembled source.
#[test]
fn a_dispatch_that_returns_to_its_caller_lists_no_instruction_inside_the_jump() {
    // pop rcx; lea rax, [rip + 2]; jmp rax; mov [rsi], edi; add edi, 1;
    // lea rax, [rip + 2]; jmp 0x2008; mov [rsi + 4], edi; mov rax, rcx; jmp 0x2008
    let bytes = [
        0x59, 0x48, 0x8d, 0x05, 0x02, 0x00, 0x00, 0x00, 0xff, 0xe0, 0x89, 0x3e, 0x83, 0xc7, 0x01, 0x48, 0x8d,
        0x05, 0x02, 0x00, 0x00, 0x00, 0xeb, 0xf0, 0x89, 0x7e, 0x04, 0x48, 0x89, 0xc8, 0xeb, 0xe8,
    ];
    let fd = raw_flow(&bytes, 0x2000, &[0x2000]);
    let graph = fd.flow_graph().expect("the flow reads as instructions");
    assert_eq!(
        graph.instructions,
        [
            (0x2000, 1), (0x2001, 7), (0x2008, 2), (0x200a, 2), (0x200c, 3),
            (0x200f, 7), (0x2016, 2), (0x2018, 3), (0x201b, 3), (0x201e, 2),
        ]
    );
    assert_eq!(
        graph.blocks[1],
        block(0x2008, 0x200a, &[(0x200a, EdgeKind::Indirect), (0x2018, EdgeKind::Indirect)], Some(Exit::Return))
    );
}

/// `mrs r0, primask` guards its read with `isCurrentModePrivileged`, whose
/// fixup replaces the p-code `msr primask, r0` starts with. The replaced op
/// still starts its instruction, and the guard ends no block.
#[test]
fn an_instruction_whose_first_op_a_fixup_replaced_keeps_its_place() {
    // Thumb: mrs r0, primask; cpsid i; msr primask, r0; bx lr
    let bytes = [0xef, 0xf3, 0x10, 0x80, 0x72, 0xb6, 0x80, 0xf3, 0x10, 0x88, 0x70, 0x47];
    let fd = on_raw_image("ARM:LE:32:Cortex:default", &bytes, 0x1000, &[0x1000], |prog, entry| {
        build_and_follow_flow(prog.arch_mut(), "f", entry, 0).unwrap()
    });
    let graph = fd.flow_graph().expect("the flow reads as instructions");
    assert_eq!(graph.instructions, [(0x1000, 4), (0x1004, 2), (0x1006, 4), (0x100a, 2)]);
    assert_eq!(graph.blocks, [block(0x1000, 0x100c, &[], Some(Exit::Return))]);
}
