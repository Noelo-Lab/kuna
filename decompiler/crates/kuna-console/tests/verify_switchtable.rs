//! End-to-end gate for `switchtable` — a computed jump's case bodies read out of
//! the table it indexes (the on-demand xref query's recursive descent).
//!
//! Fixtures: `switchtable_i386` and `switchtable_x86_64`, the reduction of
//! crackmes.one/60be2ad433c5d410b8842c95, where
//! `kuna strings --json --filter "Product Already Registered"` reported
//! `xrefs_count: 0` and no owning function for a literal the window procedure
//! plainly pushes — the descent has no successor for `JMP dword ptr [EAX*0x4 +
//! 0x4017c4]`, so every case body of the message switch was undecoded.
//!
//! Two more fixtures cover the shape real x86-64 compilers emit, reported as
//! GH-456: the table base is materialized by an instruction of its own and the
//! entries are signed 32-bit displacements, not pointers. `switchtable_pic_x86_64`
//! is the gcc form (`lea jt(%rip),%rdx; movslq (%rdx,%rax,4),%rax; add %rdx,%rax`,
//! base == table) and `pe_switchdelta_x86_64.exe` the MSVC one (`LEA
//! RDX,[__ImageBase]; MOV ECX,[RDX+RBX*4+0x2000]; ADD RCX,RDX`, base != table),
//! where each case body holds a direct `CALL` nothing else in the image reaches.
//!
//! Each fixture is one `dispatch` whose four cases push a distinct literal and
//! whose default arm pushes a fifth. The default arm is the control: it is
//! reached by the `JA` and was always attributed correctly, so a run where only
//! it has an owner is exactly the defect. The two differ in the table's stride
//! (4-byte `.long` entries, 8-byte `.quad` entries) and in how the literal's
//! address is materialized (`PUSH imm32`, RIP-relative `LEA`).

use std::path::PathBuf;

use kuna_analysis::listing::xrefs::{self, XrefIndex, XrefKind};
use kuna_console::engine::bootstrap_from_object;

/// The pinned layout of one fixture: both are linked at the same base, so only
/// the instruction lengths differ.
struct Fixture {
    name: &'static str,
    /// The function every reference below must be attributed to.
    dispatch: u64,
    /// The `JMP [index*stride + table]` that dispatches the switch.
    branch: u64,
    /// The four case bodies, in table order.
    cases: [u64; 4],
    /// The literal each case body materializes, in the same order.
    literals: [u64; 4],
    /// The literal the default arm materializes — reached by the `JA`, so it had
    /// an owner before this feature and must still have one.
    default_literal: u64,
    /// The table itself, which the branch reads as data.
    table: u64,
}

const I386: Fixture = Fixture {
    name: "switchtable_i386",
    dispatch: 0x100000,
    branch: 0x100009,
    cases: [0x100010, 0x100017, 0x10001e, 0x100025],
    literals: [0x101010, 0x10102a, 0x101043, 0x10105d],
    default_literal: 0x101077,
    table: 0x101000,
};

const X86_64: Fixture = Fixture {
    name: "switchtable_x86_64",
    dispatch: 0x100000,
    branch: 0x100007,
    cases: [0x10000e, 0x100017, 0x100020, 0x100029],
    literals: [0x101020, 0x10103a, 0x101053, 0x10106d],
    default_literal: 0x101087,
    table: 0x101000,
};

/// A delta-encoded table: the base is on its own instruction and the entries are
/// 32-bit displacements from it, so the dispatching instruction materializes no
/// constant and files no data reference at all.
struct Delta {
    name: &'static str,
    dispatch: u64,
    /// The `JMP <reg>` the chain ends in.
    branch: u64,
    /// The four case bodies, in table order.
    cases: [u64; 4],
    /// The table, which is `base + RVA` on the MSVC form.
    table: u64,
    /// What each case body reaches and nothing else does — a literal on the ELF,
    /// a direct callee on the PE.
    reached: [u64; 4],
}

const PIC_X86_64: Delta = Delta {
    name: "switchtable_pic_x86_64",
    dispatch: 0x100000,
    branch: 0x100015,
    cases: [0x100017, 0x100020, 0x100029, 0x100032],
    table: 0x101000,
    reached: [0x101010, 0x10102a, 0x101043, 0x10105d],
};

const PE_MSVC: Delta = Delta {
    name: "pe_switchdelta_x86_64.exe",
    dispatch: 0x140001040,
    branch: 0x14000105d,
    cases: [0x140001060, 0x140001070, 0x140001080, 0x140001090],
    table: 0x140002000,
    reached: [0x140001000, 0x140001010, 0x140001020, 0x140001030],
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Bootstrap the named fixture and build the index `kuna xrefs` / `kuna strings` answer out
/// of.
fn index_of(name: &str) -> XrefIndex {
    let bin = repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name);
    let specs = repo_root().join("specs");
    let spec_roots = vec![specs.to_str().unwrap().to_string()];
    let mut prog = bootstrap_from_object(bin.to_str().unwrap(), "", &spec_roots)
        .expect("bootstrap fixture with built processor specs");
    prog.commit_pending_analysis().expect("analysis commit succeeds");

    let bytes = std::fs::read(&bin).expect("fixture readable");
    let file = object::File::parse(&*bytes).expect("fixture parses");
    let seeds: Vec<u64> =
        prog.function_entries_canonical().iter().map(|e| e.addr.get_offset()).collect();
    xrefs::build(&file, prog.arch(), prog.arch().translate(), &seeds)
}

/// The defect: a literal only a case body forms is referenced by that case body,
/// and the case body belongs to the function that dispatches into it.
#[test]
fn a_literal_in_a_switch_case_body_is_owned_by_the_dispatching_function() {
    for fx in [I386, X86_64] {
        let idx = index_of(fx.name);
        for (i, &lit) in fx.literals.iter().enumerate() {
            let refs: Vec<u64> = idx.refs_to(lit).iter().map(|r| r.from).collect();
            assert!(
                !refs.is_empty(),
                "{}: case {i}'s literal at {lit:#x} is reached only through the \
                 jump table, so before this it was referenced by nothing",
                fx.name
            );
            for from in refs {
                assert_eq!(
                    idx.function_containing(from),
                    Some(fx.dispatch),
                    "{}: the reference at {from:#x} belongs to the dispatcher, \
                     not to whatever entry happens to precede the case body",
                    fx.name
                );
            }
        }
    }
}

/// Each table entry is a jump edge from the dispatch, so `kuna xrefs --to` a
/// case body names the switch that reaches it.
#[test]
fn the_dispatch_files_a_jump_edge_to_every_case_body() {
    for fx in [I386, X86_64] {
        let idx = index_of(fx.name);
        for (i, &case) in fx.cases.iter().enumerate() {
            let refs: Vec<(u64, XrefKind)> =
                idx.refs_to(case).iter().map(|r| (r.from, r.kind)).collect();
            assert!(
                refs.contains(&(fx.branch, XrefKind::Jump)),
                "{}: case {i} at {case:#x} is dispatched to from {:#x}; got {refs:?}",
                fx.name,
                fx.branch
            );
        }
    }
}

/// The stop rule. The word after the last entry is the first literal's bytes,
/// which is not a code address — so the scan ends there and the dispatch jumps
/// to the four cases and nothing else. A table read that ran on would take up
/// whatever follows it as code.
#[test]
fn the_table_scan_stops_at_the_end_of_the_table() {
    for fx in [I386, X86_64] {
        let idx = index_of(fx.name);
        let mut jumps: Vec<u64> = idx
            .refs_from_instruction(fx.branch)
            .iter()
            .filter(|r| r.kind == XrefKind::Jump)
            .map(|r| r.to)
            .collect();
        jumps.sort_unstable();
        assert_eq!(
            jumps,
            fx.cases.to_vec(),
            "{}: the dispatch jumps to exactly the four table entries",
            fx.name
        );
    }
}

/// Nothing the walk already answered moved: the table is still a data reference
/// of the branch, and the default arm's literal — reached by the `JA`, never by
/// the table — keeps the owner it always had.
#[test]
fn the_table_is_still_data_and_the_default_arm_is_unchanged() {
    for fx in [I386, X86_64] {
        let idx = index_of(fx.name);
        let table: Vec<(u64, XrefKind)> =
            idx.refs_to(fx.table).iter().map(|r| (r.from, r.kind)).collect();
        assert_eq!(
            table,
            vec![(fx.branch, XrefKind::Data)],
            "{}: the table base is the address the branch materializes",
            fx.name
        );
        let refs: Vec<u64> = idx.refs_to(fx.default_literal).iter().map(|r| r.from).collect();
        assert_eq!(refs.len(), 1, "{}: got {refs:?}", fx.name);
        assert_eq!(idx.function_containing(refs[0]), Some(fx.dispatch), "{}", fx.name);
    }
}

/// The GH-456 defect: with the base on its own instruction and the entries
/// encoded as displacements, the dispatch had no successor at all, so the case
/// bodies — and on the PE the direct calls inside them — were invisible.
#[test]
fn a_delta_table_dispatches_to_every_case_body() {
    for fx in [PIC_X86_64, PE_MSVC] {
        let idx = index_of(fx.name);
        let mut jumps: Vec<u64> = idx
            .refs_from_instruction(fx.branch)
            .iter()
            .filter(|r| r.kind == XrefKind::Jump)
            .map(|r| r.to)
            .collect();
        jumps.sort_unstable();
        assert_eq!(
            jumps,
            fx.cases.to_vec(),
            "{}: the dispatch reaches exactly the four table entries",
            fx.name
        );
    }
}

/// A case body is the dispatcher's own code, so what it reaches is attributed
/// there — the callee list `kuna decompile-graph` answers with.
#[test]
fn what_a_delta_case_body_reaches_belongs_to_the_dispatcher() {
    for fx in [PIC_X86_64, PE_MSVC] {
        let idx = index_of(fx.name);
        for (i, &to) in fx.reached.iter().enumerate() {
            let refs: Vec<u64> = idx.refs_to(to).iter().map(|r| r.from).collect();
            assert!(
                !refs.is_empty(),
                "{}: case {i} reaches {to:#x} and nothing else does",
                fx.name
            );
            for from in refs {
                assert_eq!(
                    idx.function_containing(from),
                    Some(fx.dispatch),
                    "{}: the reference at {from:#x} belongs to the dispatcher",
                    fx.name
                );
            }
        }
    }
}

/// The negative half, and why the shipped rule could not answer these: the
/// dispatching instruction materializes no constant, so the table is not among
/// the data references it files. On the MSVC form the constant that IS
/// materialized is the image base, which is not the table either.
#[test]
fn the_delta_dispatch_materializes_no_table_address() {
    for fx in [PIC_X86_64, PE_MSVC] {
        let idx = index_of(fx.name);
        let from_branch: Vec<(u64, XrefKind)> = idx
            .refs_from_instruction(fx.branch)
            .iter()
            .filter(|r| r.kind == XrefKind::Data)
            .map(|r| (r.to, r.kind))
            .collect();
        assert!(
            from_branch.is_empty(),
            "{}: the dispatch itself names no address; got {from_branch:?}",
            fx.name
        );
        let table_refs: Vec<u64> = idx.refs_to(fx.table).iter().map(|r| r.from).collect();
        assert!(
            !table_refs.contains(&fx.branch),
            "{}: the table at {:#x} is not an operand of the branch",
            fx.name,
            fx.table
        );
    }
}

/// One dispatch of `switchtable_gcc_x86_64`: the shapes gcc emits that the walk
/// could not read, each with four case bodies that call or tail-jump to a
/// function nothing else reaches.
struct Gcc {
    shape: &'static str,
    dispatch: u64,
    branch: u64,
    cases: [u64; 4],
    callees: [u64; 4],
}

const GCC: [Gcc; 8] = [
    Gcc {
        shape: "-O0: base in the unscaled index slot, cltq of eax, check ten up",
        dispatch: 0x100000,
        branch: 0x100036,
        cases: [0x100039, 0x100040, 0x100047, 0x10004e],
        callees: [0x1001a4, 0x1001a7, 0x1001aa, 0x1001ad],
    },
    Gcc {
        shape: "-O2: case-body pushes scheduled between the ja and the jump",
        dispatch: 0x100055,
        branch: 0x100072,
        cases: [0x100075, 0x10007b, 0x100081, 0x100087],
        callees: [0x1001b0, 0x1001b3, 0x1001b6, 0x1001b9],
    },
    Gcc {
        shape: "-O2: a store between the compare and its ja, a sub in the chain",
        dispatch: 0x10008e,
        branch: 0x1000ad,
        cases: [0x1000b0, 0x1000b7, 0x1000be, 0x1000c5],
        callees: [0x1001bc, 0x1001bf, 0x1001c2, 0x1001c5],
    },
    Gcc {
        shape: "-O2: base hoisted into a callee-saved register across a call",
        dispatch: 0x1000cf,
        branch: 0x1000f5,
        cases: [0x1000f8, 0x1000ff, 0x100106, 0x10010d],
        callees: [0x1001c8, 0x1001cb, 0x1001ce, 0x1001d1],
    },
    Gcc {
        shape: "a .cold fragment reaches the dispatch before the parent's prologue",
        dispatch: 0x100123,
        branch: 0x10013a,
        cases: [0x10013d, 0x100144, 0x10014b, 0x100152],
        callees: [0x1001d4, 0x1001d7, 0x1001da, 0x1001dd],
    },
    Gcc {
        shape: "jb: the check bounds the selector from below, another table follows",
        dispatch: 0x10015a,
        branch: 0x100170,
        cases: [0x100173, 0x100175, 0x100177, 0x100179],
        callees: [0x1001e0, 0x1001e3, 0x1001e6, 0x1001e9],
    },
    Gcc {
        shape: "an and-masked index under a lower-bound-only check",
        dispatch: 0x10017c,
        branch: 0x100194,
        cases: [0x100197, 0x100199, 0x10019b, 0x10019d],
        callees: [0x1001ec, 0x1001ef, 0x1001f2, 0x1001f5],
    },
    Gcc {
        shape: "clang's x & 3 under an unrelated y <= 200 check, another table follows",
        dispatch: 0x100231,
        branch: 0x10024c,
        cases: [0x10024e, 0x100250, 0x100252, 0x100254],
        callees: [0x10026e, 0x100271, 0x100274, 0x100277],
    },
];

/// clang's Duff's device (bash `internal_malloc`): eight cases behind `and
/// $0x7`, with the byte count checked above and a `cmovae` (a conditional
/// branch inside its own instruction) between the mask and the jump.
const DUFF: Gcc8 = Gcc8 {
    dispatch: 0x1001f8,
    branch: 0x10021e,
    cases: [0x100220, 0x100222, 0x100224, 0x100226, 0x100228, 0x10022a, 0x10022c, 0x10022e],
    callees: [0x100256, 0x100259, 0x10025c, 0x10025f, 0x100262, 0x100265, 0x100268, 0x10026b],
};

struct Gcc8 {
    dispatch: u64,
    branch: u64,
    cases: [u64; 8],
    callees: [u64; 8],
}

/// The masked Duff's device reads exactly its eight cases: the cmov is no
/// guard, and the byte-count check above it is looser than the mask.
#[test]
fn a_cmov_between_the_mask_and_the_jump_is_no_guard() {
    let idx = index_of("switchtable_gcc_x86_64");
    let mut jumps: Vec<u64> = idx
        .refs_from_instruction(DUFF.branch)
        .iter()
        .filter(|r| r.kind == XrefKind::Jump)
        .map(|r| r.to)
        .collect();
    jumps.sort_unstable();
    assert_eq!(jumps, DUFF.cases);
    for callee in DUFF.callees {
        let owners: Vec<Option<u64>> =
            idx.refs_to(callee).iter().map(|r| idx.function_containing(r.from)).collect();
        assert_eq!(owners, [Some(DUFF.dispatch)], "{callee:#x}");
    }
}

/// Each dispatch reaches exactly its four cases: a table the walk cannot read
/// leaves the case bodies undecoded, and a bound it misreads runs on into the
/// next table, whose entries are code addresses measured from the wrong base.
#[test]
fn every_gcc_dispatch_reaches_exactly_its_cases() {
    let idx = index_of("switchtable_gcc_x86_64");
    let mut wrong = Vec::new();
    for fx in GCC {
        let mut jumps: Vec<u64> = idx
            .refs_from_instruction(fx.branch)
            .iter()
            .filter(|r| r.kind == XrefKind::Jump)
            .map(|r| r.to)
            .collect();
        jumps.sort_unstable();
        if jumps != fx.cases {
            wrong.push(format!("{}: {jumps:#x?}", fx.shape));
        }
    }
    assert!(wrong.is_empty(), "dispatches that do not reach exactly their cases:\n{}", wrong.join("\n"));
}

/// The call edge the bug report is about: a function called only from a case
/// body has its caller, and the caller is the function that dispatches.
#[test]
fn a_function_called_only_from_a_case_body_has_its_dispatcher_as_caller() {
    let idx = index_of("switchtable_gcc_x86_64");
    let mut wrong = Vec::new();
    for fx in GCC {
        for callee in fx.callees {
            let owners: Vec<Option<u64>> = idx
                .refs_to(callee)
                .iter()
                .filter(|r| matches!(r.kind, XrefKind::Call | XrefKind::Jump))
                .map(|r| idx.function_containing(r.from))
                .collect();
            if owners != [Some(fx.dispatch)] {
                wrong.push(format!("{}: {callee:#x} reached from {owners:#x?}", fx.shape));
            }
        }
    }
    assert!(wrong.is_empty(), "case-body callees without their dispatcher:\n{}", wrong.join("\n"));
}

/// One dispatch of `switchflow_x86_64` (issue #1824) whose base or range check
/// lies past where the straight step back from the jump stops.
const FLOW: [Gcc; 5] = [
    Gcc {
        shape: "clang: base hoisted above an if/else jmp and a loop head",
        dispatch: 0x100010,
        branch: 0x100068,
        cases: [0x10006a, 0x100074, 0x10007e, 0x100088],
        callees: [0x100406, 0x100408, 0x10040a, 0x10040c],
    },
    Gcc {
        shape: "MSVC: the first of two switches on one base",
        dispatch: 0x1000a5,
        branch: 0x1000c3,
        cases: [0x1000c5, 0x1000cc, 0x1000d3, 0x1000da],
        callees: [0x10040e, 0x100410, 0x100412, 0x100414],
    },
    Gcc {
        shape: "MSVC: the second switch, after the first one's case jmps",
        dispatch: 0x1000a5,
        branch: 0x1000f6,
        cases: [0x1000f8, 0x1000ff, 0x100106, 0x10010d],
        callees: [0x100416, 0x100418, 0x10041a, 0x10041c],
    },
    Gcc {
        shape: "clang: the range check twenty instructions up",
        dispatch: 0x100115,
        branch: 0x1001a9,
        cases: [0x1001ab, 0x1001b2, 0x1001b9, 0x1001c0],
        callees: [0x10041e, 0x100420, 0x100422, 0x100424],
    },
    Gcc {
        shape: "MSVC: a far jae on the selector the table index was copied from",
        dispatch: 0x1001c7,
        branch: 0x10026a,
        cases: [0x10026c, 0x100271, 0x100276, 0x10027b],
        callees: [0x100426, 0x100428, 0x10042a, 0x10042c],
    },
];

/// Dispatches of `switchflow_x86_64` that must read no table: a far check of
/// another register, a far check a branch bypasses, a base above a block
/// boundary under a check of the byte count rather than the index, and a far
/// check of the register a call then returns in.
const UNREAD: [(&str, u64, [u64; 4]); 4] = [
    ("far check of another register", 0x100312, [0x10042e, 0x100430, 0x100432, 0x100434]),
    ("far check a branch bypasses", 0x1003c2, [0x100436, 0x100438, 0x10043a, 0x10043c]),
    ("crossed base, check of another value", 0x1003f9, [0x10043e, 0x100440, 0x100442, 0x100444]),
    ("far check of a register a call overwrites", 0x100560, [0x10056b, 0x10056d, 0x10056f, 0x100571]),
];

/// Each dispatch reaches exactly its four cases, and each case body's callee
/// has the dispatching function as its one caller. `far_copy`'s check is
/// `jae`, so a fifth entry (`shared`'s first case, measured from the same
/// base) is not one.
#[test]
fn a_base_or_range_check_past_a_block_boundary_reaches_exactly_the_cases() {
    let wrong = exact_cases(&index_of("switchflow_x86_64"), &FLOW);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where each dispatch in `flows` reaches other than exactly its four cases, or
/// a case body's callee has another caller than the dispatching function.
fn exact_cases(idx: &XrefIndex, flows: &[Gcc]) -> Vec<String> {
    let mut wrong = Vec::new();
    for fx in flows {
        let mut jumps: Vec<u64> = idx
            .refs_from_instruction(fx.branch)
            .iter()
            .filter(|r| r.kind == XrefKind::Jump)
            .map(|r| r.to)
            .collect();
        jumps.sort_unstable();
        if jumps != fx.cases {
            wrong.push(format!("{}: {jumps:#x?}", fx.shape));
        }
        for callee in fx.callees {
            let owners: Vec<Option<u64>> = idx
                .refs_to(callee)
                .iter()
                .filter(|r| matches!(r.kind, XrefKind::Call | XrefKind::Jump))
                .map(|r| idx.function_containing(r.from))
                .collect();
            if owners != [Some(fx.dispatch)] {
                wrong.push(format!("{}: {callee:#x} reached from {owners:#x?}", fx.shape));
            }
        }
    }
    wrong
}

/// A check that bounds another value than the table index, that a branch
/// enters below, or that a call separates from the index, states no case
/// count, so no entry is read.
#[test]
fn a_check_of_another_value_or_one_a_branch_bypasses_reads_no_table() {
    assert_unread(&index_of("switchflow_x86_64"), &UNREAD);
}

/// Each dispatch in `unread` reaches nothing, and nothing calls its callees.
fn assert_unread(idx: &XrefIndex, unread: &[(&str, u64, [u64; 4])]) {
    for &(shape, branch, callees) in unread {
        let jumps: Vec<u64> =
            idx.refs_from_instruction(branch).iter().filter(|r| r.kind == XrefKind::Jump).map(|r| r.to).collect();
        assert!(jumps.is_empty(), "{shape}: {jumps:#x?}");
        for callee in callees {
            assert!(idx.refs_to(callee).is_empty(), "{shape}: {callee:#x} is reached");
        }
    }
}

/// The dispatches of `switchflow2_x86_64` (issue #1824's follow-up) whose base
/// the slice reaches only past a block several branches of one run enter, or
/// whose range check bounds a byte table's index rather than the jump table's.
const FLOW2: [Gcc; 3] = [
    Gcc {
        shape: "MSVC: a byte-index switch after another switch on one base",
        dispatch: 0x100010,
        branch: 0x100069,
        cases: [0x10006b, 0x100072, 0x100079, 0x100080],
        callees: [0x100263, 0x100265, 0x100267, 0x100269],
    },
    Gcc {
        shape: "MSVC: a dispatch block three branches of an && chain enter",
        dispatch: 0x100088,
        branch: 0x1000c1,
        cases: [0x1000c3, 0x1000ca, 0x1000d1, 0x1000d8],
        callees: [0x10026b, 0x10026d, 0x10026f, 0x100271],
    },
    Gcc {
        shape: "MSVC: a halfword-index switch, its table indexed by twice the selector",
        dispatch: 0x10033a,
        branch: 0x100363,
        cases: [0x100365, 0x10036a, 0x10036f, 0x100374],
        callees: [0x10041a, 0x10041c, 0x10041e, 0x100420],
    },
];

/// Dispatches of `switchflow2_x86_64` that must read no table: a byte table
/// that skips a value, a check of another register than the byte table's
/// index, a run that loads another base between its branches into the
/// dispatch block, a run another branch enters between them, branches into
/// the dispatch block from two runs, a byte table indexed at twice its
/// width, a halfword table indexed at its byte offset, a sign-extended byte
/// table, and a run that loads another base past the branches the walk has
/// decoded when it reaches the dispatch.
const UNREAD2: [(&str, u64, [u64; 4]); 9] = [
    ("byte table that skips a value", 0x100116, [0x100273, 0x100275, 0x100277, 0x100279]),
    ("check of another register than the byte table's index", 0x100157, [0x10027b, 0x10027d, 0x10027f, 0x100281]),
    ("run that loads another base", 0x1001a3, [0x100283, 0x100285, 0x100287, 0x100289]),
    ("run another branch enters", 0x1001f6, [0x10028b, 0x10028d, 0x10028f, 0x100291]),
    ("branches from two runs", 0x10024c, [0x100293, 0x100295, 0x100297, 0x100299]),
    ("byte table indexed at twice its width", 0x1003a4, [0x100422, 0x100424, 0x100426, 0x100428]),
    ("halfword table indexed at its byte offset", 0x1003d9, [0x10042a, 0x10042c, 0x10042e, 0x100430]),
    ("sign-extended byte table", 0x10040e, [0x100432, 0x100434, 0x100436, 0x100438]),
    ("run that loads another base past the decoded branches", 0x100509, [0x100516, 0x100518, 0x10051a, 0x10051c]),
];

/// A byte-index table counts the values its byte table takes under the
/// check, so the jump table followed by another one measured from the same
/// base reads four entries and not ten; and an `&&` chain's three branches
/// into the dispatch block lead back to the one base above the loop.
#[test]
fn a_byte_index_table_or_a_block_one_run_enters_reaches_exactly_the_cases() {
    let wrong = exact_cases(&index_of("switchflow2_x86_64"), &FLOW2);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A byte table that skips a value, a check of another register, branches
/// into the dispatch block that do not all leave one run with one base, or a
/// byte or halfword table read at another scale than its width or
/// sign-extended, read no table.
#[test]
fn a_sparse_byte_table_or_branches_with_different_bases_read_no_table() {
    assert_unread(&index_of("switchflow2_x86_64"), &UNREAD2);
}

/// The dispatches of `switchflow3_x86_64` (issue #1824's second follow-up)
/// whose range check compares against a register that holds one constant on
/// every decoded path into it, once with `ja` and once with `jae`.
const FLOW3: [Gcc; 2] = [
    Gcc {
        shape: "MSVC: a range check against a register the loop head is entered with",
        dispatch: 0x100010,
        branch: 0x100036,
        cases: [0x100038, 0x100042, 0x10004b, 0x100057],
        callees: [0x10029d, 0x10029f, 0x1002a1, 0x1002a3],
    },
    Gcc {
        shape: "MSVC: a jae against a register, which sends the register's value away",
        dispatch: 0x1003a4,
        branch: 0x1003ca,
        cases: [0x1003cc, 0x1003d8, 0x1003e1, 0x1003ed],
        callees: [0x100406, 0x100408, 0x10040a, 0x10040c],
    },
];

/// The code `held_jae`'s fifth word names, which its `jae` keeps out of the
/// table, and the function only it calls.
const PAST_JAE: (u64, u64) = (0x100400, 0x10040e);

/// Dispatches of `switchflow3_x86_64` that must read no table: three indexes
/// built from comparisons with no range check, whose table a `default` the
/// compiler was told is unreachable sizes by the case labels rather than by
/// the values the index takes; a bound register the loop's latch overwrites, a
/// check of two registers neither of which is the index, a loop head two
/// branches enter, a bound register set from an argument, an index that adds
/// a loaded byte, and an index a branch enters halfway through its computation.
const UNREAD3: [(&str, u64, [u64; 4]); 9] = [
    ("index from a cmov and a setae", 0x100091, [0x1002a5, 0x1002a7, 0x1002a9, 0x1002ab]),
    ("index from a seta, an sbb and a seta", 0x1000ca, [0x1002ad, 0x1002af, 0x1002b1, 0x1002b3]),
    ("index from a lea of twice a setae and two cmovs", 0x10010b, [0x1002b5, 0x1002b7, 0x1002bb, 0x1002bd]),
    ("bound register the latch overwrites", 0x10014c, [0x1002bf, 0x1002c1, 0x1002c3, 0x1002c5]),
    ("check of two registers neither of which is the index", 0x100197, [0x1002c7, 0x1002c9, 0x1002cb, 0x1002cd]),
    ("loop head two branches enter", 0x1001dd, [0x1002cf, 0x1002d1, 0x1002d3, 0x1002d5]),
    ("bound register set from an argument", 0x100226, [0x1002d7, 0x1002d9, 0x1002db, 0x1002dd]),
    ("index that adds a loaded byte", 0x100263, [0x1002df, 0x1002e1, 0x1002e3, 0x1002e5]),
    ("index a branch enters halfway", 0x100293, [0x1002e7, 0x1002e9, 0x1002eb, 0x1002ed]),
];

/// A register bound proven constant on every decoded path reads exactly the
/// cases although another table follows, and a `jae` against it admits one
/// case fewer than a `ja`.
#[test]
fn a_register_bound_reaches_exactly_the_cases() {
    let idx = index_of("switchflow3_x86_64");
    let wrong = exact_cases(&idx, &FLOW3);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let (past, callee) = PAST_JAE;
    assert!(idx.refs_to(past).is_empty(), "the word past the table at {past:#x} is filed");
    assert!(idx.refs_to(callee).is_empty(), "{callee:#x} is reached");
}

/// A bound register that is not one constant on every decoded path, a check
/// of another value, or an index with no range check, reads no table.
#[test]
fn a_register_bound_that_varies_or_an_index_with_no_range_check_reads_no_table() {
    assert_unread(&index_of("switchflow3_x86_64"), &UNREAD3);
}

/// The dispatches of `switchcount_x86_64`, whose tables sit back to back:
/// absolute tables the jump names in its operand behind `ja`, behind no range
/// check and behind `jae`, a relative table behind `jae`, and an absolute
/// table a loop dispatches through at its head and again at its latch.
const COUNT: [Gcc; 6] = [
    Gcc {
        shape: "absolute table behind cmp $3; ja",
        dispatch: 0x100020,
        branch: 0x100027,
        cases: [0x10002e, 0x100034, 0x10003a, 0x100040],
        callees: [0x1000d0, 0x1000e0, 0x1000f0, 0x100100],
    },
    Gcc {
        shape: "absolute table with no range check, before the next function's",
        dispatch: 0x100049,
        branch: 0x10004b,
        cases: [0x100052, 0x100058, 0x10005e, 0x100064],
        callees: [0x100110, 0x100120, 0x100130, 0x100140],
    },
    Gcc {
        shape: "absolute table behind cmp $4; jae",
        dispatch: 0x10006a,
        branch: 0x100071,
        cases: [0x100078, 0x10007e, 0x100084, 0x10008a],
        callees: [0x100150, 0x100160, 0x100170, 0x100180],
    },
    Gcc {
        shape: "relative table behind cmp $4; jae",
        dispatch: 0x100093,
        branch: 0x1000a8,
        cases: [0x1000aa, 0x1000b0, 0x1000b6, 0x1000bc],
        callees: [0x100190, 0x1001a0, 0x1001b0, 0x1001c0],
    },
    Gcc {
        shape: "absolute table behind cmp $3; ja, at a loop's head",
        dispatch: 0x1001eb,
        branch: 0x1001f2,
        cases: [0x1001f9, 0x100205, 0x100211, 0x10021a],
        callees: [0x100240, 0x100250, 0x100260, 0x100270],
    },
    Gcc {
        shape: "the same table at the loop's latch, one case entering it through and $1",
        dispatch: 0x1001eb,
        branch: 0x10022a,
        cases: [0x1001f9, 0x100205, 0x100211, 0x10021a],
        callees: [0x100240, 0x100250, 0x100260, 0x100270],
    },
];

/// The routines the word after each `jae` table names, which its check keeps
/// out of the table.
const PAST_COUNT: [u64; 2] = [0x1001d0, 0x1001e0];

/// Each table ends where its range check says, `jae` admitting one case fewer
/// than `ja`, or with none at the next function's table: read to the first
/// word that is not code, the first one ran on through all three tables after
/// it. A mask one case body ends with does not bound the latch's dispatch.
#[test]
fn a_table_ends_where_its_range_check_or_the_next_table_says() {
    let idx = index_of("switchcount_x86_64");
    let wrong = exact_cases(&idx, &COUNT);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for past in PAST_COUNT {
        assert!(idx.refs_to(past).is_empty(), "the word past the table naming {past:#x} is filed");
    }
}

/// The dispatches of `switchflow4_x86_64` (issue #1824's `bound_in_register`
/// and `loop_ifelse_switch` from gcc 11, clang 14, clang 21 and clang-cl): a
/// range check above a check of another argument, the same with the base set
/// ahead of the loop a jmp enters, and a base set ahead of a loop whose head
/// holds the check, once with calls in the loop.
const FLOW4: [Gcc; 4] = [
    Gcc {
        shape: "gcc 11: a range check above a check of another argument",
        dispatch: 0x100000,
        branch: 0x10001e,
        cases: [0x100020, 0x100025, 0x10002a, 0x10002f],
        callees: [0x100255, 0x100257, 0x100259, 0x10025b],
    },
    Gcc {
        shape: "clang 21, clang-cl: the checks and the base on the way into the loop",
        dispatch: 0x10003d,
        branch: 0x100068,
        cases: [0x10006a, 0x100076, 0x10007f, 0x10008b],
        callees: [0x10025d, 0x10025f, 0x100261, 0x100263],
    },
    Gcc {
        shape: "clang 14: the base set ahead of the loop whose head holds the check",
        dispatch: 0x10009e,
        branch: 0x1000be,
        cases: [0x1000c0, 0x1000cc, 0x1000d8, 0x1000e4],
        callees: [0x100265, 0x100267, 0x100269, 0x10026b],
    },
    Gcc {
        shape: "clang-cl: the base in a callee-saved register across the loop's calls",
        dispatch: 0x1000f1,
        branch: 0x10012f,
        cases: [0x100141, 0x100148, 0x10014f, 0x100156],
        callees: [0x10026d, 0x10026f, 0x100271, 0x100273],
    },
];

/// Dispatches of `switchflow4_x86_64` that must read no table: a second check
/// of a value computed from the index (only two of the four values the first
/// admits reach the two-entry table), a base the latch sets to another table,
/// a base in a register a call on the latch does not preserve, and a check
/// that admits six values above a four-entry table (an unreachable `default`)
/// followed by another function's table or by the same function's next one.
const UNREAD4: [(&str, u64, [u64; 4]); 5] = [
    ("second check of a value computed from the index", 0x100181, [0x100279, 0x10027b, 0x100279, 0x10027b]),
    ("base the latch sets to another table", 0x1001f4, [0x100285, 0x100287, 0x100289, 0x10028b]),
    ("base a call on the latch may change", 0x100235, [0x10028d, 0x10028f, 0x100291, 0x100293]),
    ("check wider than a table another function's follows", 0x100349, [0x1003b8, 0x1003ba, 0x1003bc, 0x1003be]),
    ("check wider than a table the function's next follows", 0x10038e, [0x1003c4, 0x1003c6, 0x1003c8, 0x1003ca]),
];

/// A range check on a path in from the function's entry whose other checks
/// test other arguments, and a table base that holds one constant on every
/// decoded path into the loop, read exactly the cases although another table
/// follows each.
#[test]
fn a_check_or_a_base_on_the_way_into_a_loop_reaches_exactly_the_cases() {
    let wrong = exact_cases(&index_of("switchflow4_x86_64"), &FLOW4);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A second check of a value the index may bound, a base that is not one
/// constant on every decoded path, or a check whose count would run the table
/// into another function's code or the function's next table, reads no table.
#[test]
fn a_check_of_a_derived_value_or_a_base_that_varies_reads_no_table() {
    assert_unread(&index_of("switchflow4_x86_64"), &UNREAD4);
}

/// Dispatches appended to `switchflow4_x86_64`: `cmp $4,%dl; jb` into the
/// dispatch, the error path falling through ahead of it, admits four cases
/// although the read waits for the walk to drain (twice, each followed by the
/// next function's table); and a loop's head reads its table through the
/// check on the way in.
const FLOW4B: [Gcc; 3] = [
    Gcc {
        shape: "clang 14: cmp $4,%dl; jb into the dispatch, the next function's table after it",
        dispatch: 0x10048e,
        branch: 0x1004b6,
        cases: [0x1004b8, 0x1004bf, 0x1004c6, 0x1004cd],
        callees: [0x1005cc, 0x1005ce, 0x1005d0, 0x1005d2],
    },
    Gcc {
        shape: "clang 14: the same, a word naming code after it",
        dispatch: 0x1004d4,
        branch: 0x1004fc,
        cases: [0x1004fe, 0x100505, 0x10050c, 0x100513],
        callees: [0x1005d4, 0x1005d6, 0x1005d8, 0x1005da],
    },
    Gcc {
        shape: "clang 14: a loop's head, read through the check on the way in",
        dispatch: 0x10051a,
        branch: 0x10054b,
        cases: [0x10054d, 0x100561, 0x100570, 0x100588],
        callees: [0x1005dc, 0x1005de, 0x1005e0, 0x1005e2],
    },
];

/// A check that admits six values above a four-entry table followed by a
/// second switch's, whose base is set ahead of a loop and kept across its
/// call so no fold of the function reaches it: the code names its address.
const UNREAD4B: [(&str, u64, [u64; 4]); 1] =
    [("check wider than a table only a named address ends", 0x100430, [0x1005b8, 0x1005ba, 0x1005bc, 0x1005be])];

/// `loop_mask`'s latch, which every case body enters and the last falls into
/// from an `and $1`: a mask on one path into the dispatch bounds nothing.
const MASK_LATCH: u64 = 0x1005ab;

/// A `jb` into the dispatch counts exactly the values below its constant, a
/// table read through a check on the way in ends where the code names another
/// object, and a mask on one of the paths into a dispatch states no count.
#[test]
fn a_jb_check_a_named_follower_and_a_latch_mask_bound_exactly() {
    let idx = index_of("switchflow4_x86_64");
    let wrong = exact_cases(&idx, &FLOW4B);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_unread(&idx, &UNREAD4B);
    let latch: Vec<u64> =
        idx.refs_from_instruction(MASK_LATCH).iter().filter(|r| r.kind == XrefKind::Jump).map(|r| r.to).collect();
    assert!(latch.is_empty(), "the latch read its table through a mask on one path: {latch:#x?}");
}

/// `switchflow4_x86_64`'s `chain_memory`: `cmp $3,%edi; ja` above a check of
/// memory (`cmpl $0,(%rsi); je`) bounds the table, which ends clear. The
/// chain rule finds no bound past a check of memory; the index's own check up
/// the run does.
const CHAIN_MEMORY: Gcc = Gcc {
    shape: "a check of the index above a check of memory",
    dispatch: 0x100193,
    branch: 0x1001ad,
    cases: [0x1001af, 0x1001b4, 0x1001b9, 0x1001be],
    callees: [0x10027d, 0x10027f, 0x100281, 0x100283],
};

/// The dispatches of `byteguard_x86_64` (issue #2226, clang's
/// `PPCTargetLowering::LowerAsmOperandForConstraint` in libLLVM): a byte check
/// of `lea -0x49(%r9),%eax` bounds the index `add $-0x49,%r9d` recomputes after
/// eax is reused, with a check of another value (`cmp $0x40,%r11`) nearer the
/// jump, once within sixteen instructions of it and once past them, with the
/// check on the whole recomputed value, and with two checks of a copy of the
/// byte, one each way (`cmp $0x49,%al; jb` and `cmp $0x50,%al; ja`). Each is
/// (shape, dispatching function, jump, first case body, first callee); case
/// bodies are 7 bytes apart and callees 2.
const BYTEGUARD: [(&str, u64, u64, u64, u64); 4] = [
    ("byte check above a near check of another value", 0x10002f, 0x100073, 0x100077, 0x1004f0),
    ("dword check above a near check of another value", 0x10013d, 0x100182, 0x100186, 0x100510),
    ("byte check past sixteen instructions", 0x1001c5, 0x100227, 0x10022b, 0x100520),
    ("two byte checks, one each way", 0x100466, 0x1004ad, 0x1004b1, 0x100560),
];

/// Dispatches of `byteguard_x86_64` that must read no table: a byte check the
/// biased value wraps (with and without a near check of another value), a
/// byte check of a 32-bit load, and a path loading another index jumping in
/// below the check. Each is (shape, jump, first callee).
const BYTEGUARD_UNREAD: [(&str, u64, u64); 4] = [
    ("wrapping byte check under a near check of another value", 0x1000fa, 0x100500),
    ("byte check of a 32-bit load", 0x1002cb, 0x100530),
    ("wrapping byte check", 0x100370, 0x100540),
    ("another index jumped in below the check", 0x10041e, 0x100550),
];

/// `byteguard_x86_64`'s `unused_head`: `lea -0x4b(%r9),%eax; cmp $5,%al` lets
/// the index be 2 to 7 of a table of eight, whose first two entries go to the
/// default. (dispatching function, jump, first case body, default, first
/// callee); its six case bodies are 7 bytes apart and callees 2.
const UNUSED_HEAD: (u64, u64, u64, u64, u64) = (0x100570, 0x1005b4, 0x1005b8, 0x1005e2, 0x1005e9);

/// `byteguard_x86_64`'s `wide_open` (clang 21's libclang-cpp): `cmp $-5,%edx;
/// jae` on `lea -0x3f(%rcx),%edx` lets all but five values through, so the
/// index's own check bounds nothing, and nor does the count it states, past
/// the table cap. (dispatching function, jump, first case body, first
/// callee); its four case bodies are 7 bytes apart and callees 2.
const WIDE_OPEN: (u64, u64, u64, u64) = (0x1005f5, 0x100616, 0x100619, 0x10064c);

/// The index's own check bounds its table where the code compares the value
/// in another register, so each dispatch reaches exactly its eight cases and
/// not the next table's entries, and a table whose first entries no index
/// reaches still has them; a check that does not bound the index, or that a
/// path with another index bypasses, reads no table.
#[test]
fn a_check_of_the_index_value_in_another_register_reaches_exactly_the_cases() {
    let wrong = exact_cases(&index_of("switchflow4_x86_64"), &[CHAIN_MEMORY]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let idx = index_of("byteguard_x86_64");
    let jumps = |branch: u64| {
        let mut to: Vec<u64> =
            idx.refs_from_instruction(branch).iter().filter(|r| r.kind == XrefKind::Jump).map(|r| r.to).collect();
        to.sort_unstable();
        to
    };
    for (shape, dispatch, branch, case0, callee0) in BYTEGUARD {
        let want: Vec<u64> = (0..8).map(|i| case0 + 7 * i).collect();
        assert_eq!(jumps(branch), want, "{shape}");
        for callee in (0..8).map(|i| callee0 + 2 * i) {
            let owners: Vec<Option<u64>> = idx
                .refs_to(callee)
                .iter()
                .filter(|r| matches!(r.kind, XrefKind::Call | XrefKind::Jump))
                .map(|r| idx.function_containing(r.from))
                .collect();
            assert_eq!(owners, [Some(dispatch)], "{shape}: {callee:#x}");
        }
    }
    let (dispatch, branch, case0, default, callee0) = UNUSED_HEAD;
    let mut want: Vec<u64> = (0..6).map(|i| case0 + 7 * i).collect();
    want.push(default);
    assert_eq!(jumps(branch), want, "unused head");
    for callee in (0..6).map(|i| callee0 + 2 * i) {
        let owners: Vec<Option<u64>> = idx
            .refs_to(callee)
            .iter()
            .filter(|r| r.kind == XrefKind::Call)
            .map(|r| idx.function_containing(r.from))
            .collect();
        assert_eq!(owners, [Some(dispatch)], "unused head: {callee:#x}");
    }
    for (shape, branch, callee0) in BYTEGUARD_UNREAD {
        assert!(jumps(branch).is_empty(), "{shape}: {:#x?}", jumps(branch));
        for callee in (0..8).map(|i| callee0 + 2 * i) {
            assert!(idx.refs_to(callee).is_empty(), "{shape}: {callee:#x} is reached");
        }
    }
}

/// An index whose own check bounds nothing, under a count past the table cap,
/// has its table read as far as its entries are code, as before, rather than
/// none.
#[test]
fn an_own_check_that_bounds_nothing_leaves_a_count_past_the_cap_read() {
    let idx = index_of("byteguard_x86_64");
    let (dispatch, branch, case0, callee0) = WIDE_OPEN;
    let mut to: Vec<u64> =
        idx.refs_from_instruction(branch).iter().filter(|r| r.kind == XrefKind::Jump).map(|r| r.to).collect();
    to.sort_unstable();
    let want: Vec<u64> = (0..4).map(|i| case0 + 7 * i).collect();
    assert_eq!(to, want);
    for callee in (0..4).map(|i| callee0 + 2 * i) {
        let owners: Vec<Option<u64>> = idx
            .refs_to(callee)
            .iter()
            .filter(|r| r.kind == XrefKind::Call)
            .map(|r| idx.function_containing(r.from))
            .collect();
        assert_eq!(owners, [Some(dispatch)], "{callee:#x}");
    }
}

/// The second dispatches of `switchflow5_x86_64` (issue #1824's third
/// follow-up): MSVC's switch whose `default` body is also one of its own
/// table's targets, entered by the range check's `ja` and by the table jump
/// right below it, runs an `&&` chain ahead of a second switch on the same
/// base, once after a plain table and once after a byte-index one.
const FLOW5: [Gcc; 2] = [
    Gcc {
        shape: "MSVC: a second switch after a plain table whose default is one of its cases",
        dispatch: 0x100010,
        branch: 0x10007d,
        cases: [0x10007f, 0x100086, 0x10008d, 0x100094],
        callees: [0x100380, 0x100390, 0x1003a0, 0x1003b0],
    },
    Gcc {
        shape: "MSVC: a second switch after a byte-index table whose default is one of its cases",
        dispatch: 0x1000a8,
        branch: 0x10011e,
        cases: [0x100120, 0x100127, 0x10012e, 0x100135],
        callees: [0x1003c0, 0x1003d0, 0x1003e0, 0x1003f0],
    },
];

/// Second dispatches of `switchflow5_x86_64` that must read no table: a run
/// that loads the second table's base between the `ja` and the table jump, a
/// run another branch enters between them, and a case body that loads another
/// base and jumps into the `default` body.
const UNREAD5: [(&str, u64, [u64; 4]); 3] = [
    ("run that loads the base between the ja and the table jump", 0x1001c6, [0x100400, 0x100410, 0x100420, 0x100430]),
    ("run another branch enters", 0x100279, [0x100440, 0x100450, 0x100460, 0x100470]),
    ("case body that loads another base and jumps into the default", 0x100323, [0x100480, 0x100490, 0x1004a0, 0x1004b0]),
];

/// A `default` body the range check's `ja` and the table jump right below it
/// both enter leads back to the one base above the loop, so the switch after
/// its `&&` chain reaches exactly its cases.
#[test]
fn a_default_body_its_own_table_enters_reaches_exactly_the_cases() {
    let wrong = exact_cases(&index_of("switchflow5_x86_64"), &FLOW5);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Branches into the `default` body that do not all leave one run with one
/// base read no table.
#[test]
fn a_default_body_entered_with_another_base_reads_no_table() {
    assert_unread(&index_of("switchflow5_x86_64"), &UNREAD5);
}
