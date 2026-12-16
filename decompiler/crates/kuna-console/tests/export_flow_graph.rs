//! A project export carries the control-flow graph each decompile followed, at
//! the level of its machine instructions (`kuna_decomp::kuna_flowgraph`).
//! `scale` in `checked_arith_x86_64` checks two operations for overflow, each
//! with a conditional branch over a `ud1` trap; `llvm-objdump -d` (LLVM 22.1)
//! decodes it as the instructions below.
use kuna_console::engine::bootstrap_from_object;
use kuna_console::project::decompile_export_targets;
use kuna_decomp::kuna_flowgraph::{EdgeKind, Exit, FlowBlock, FlowGraph};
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
    let results = decompile_export_targets(&mut prog, targets);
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
