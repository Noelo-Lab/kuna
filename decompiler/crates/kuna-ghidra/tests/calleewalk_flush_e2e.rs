//! In Ghidra mode the host flushes after every function, and kuna keeps a
//! callee walk's trace across the flush (`kuna_calleepurge.rs`, `traced_walk`).
//! These drives decompile the same x86-32 function on both sides of a flush and
//! pin that the kept walks give the output a fresh walk gives: unchanged when
//! nothing changed, and the changed answer when a host fact the walk read
//! changed in between.

#[path = "ghidra_sim/mod.rs"]
mod ghidra_sim;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::marshal::PackedEncode;
use kuna_ghidra::process::GhidraProcess;

use ghidra_sim::oracle::{generate_tspec, repo_root, SimOracle};
use ghidra_sim::{
    cmd_decompile_at, cmd_deregister_program, cmd_flush_native, cmd_register_program,
    cmd_set_action, parse_decompile_doc, trace_session, AnswerSource, MockReader, MockState,
    MockWriter,
};

/// `start` calls `outer`, which calls `framed`, which calls `wrap`, which
/// calls `seh_body` (see `calleedepth_pe_i386.asm`).
const START: &str = "sub_4010e0";
const FRAMED: u64 = 0x4010a0;
/// The code only the walk of `outer` decodes: `seh_prolog4` up to `framed`.
const WALKED: std::ops::Range<u64> = 0x401000..0x4010c0;

/// The sim oracle, with `mutate` applied to every answer once armed.
struct Armed<F: Fn(&mut SimOracle)> {
    oracle: SimOracle,
    armed: Rc<Cell<bool>>,
    mutate: F,
}

impl<F: Fn(&mut SimOracle)> AnswerSource for Armed<F> {
    fn respond(&mut self, doc: &[u8]) -> Vec<u8> {
        if self.armed.get() {
            (self.mutate)(&mut self.oracle);
        }
        self.oracle.respond(doc)
    }
}

/// registerProgram, decompileAt(start), flushNative, decompileAt(start),
/// deregisterProgram with `before` applied from the start and `after` from the
/// flush on: the two C texts and the walked addresses getPcode was asked for
/// before and after the flush.
fn drive(
    before: impl FnOnce(&mut SimOracle),
    after: impl Fn(&mut SimOracle) + 'static,
) -> (String, String, BTreeSet<u64>, BTreeSet<u64>) {
    let binary =
        repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures/calleedepth_pe_i386.exe");
    let mut oracle = SimOracle::bootstrap(&binary);
    before(&mut oracle);
    let entry = entry_of(&oracle, &binary);
    let tspec = generate_tspec(&oracle.manager, oracle.big_endian, oracle.unique_base);
    let dir = repo_root().join("specs/Ghidra/Processors/x86/data/languages");
    let pspec = std::fs::read(dir.join("x86.pspec")).expect("vendored x86.pspec");
    let cspec = std::fs::read(dir.join("x86win.cspec")).expect("vendored x86win.cspec");
    let manager = Rc::clone(&oracle.manager);

    let mut packed = Vec::new();
    entry.encode(&mut PackedEncode::new(&mut packed)).expect("entry addr encodes");
    let mut commands = Vec::new();
    cmd_register_program(&mut commands, &pspec, &cspec, &tspec, ghidra_sim::DEFAULT_CORETYPES_XML);
    cmd_set_action(&mut commands, "0", "decompile", "c");
    cmd_decompile_at(&mut commands, "0", &packed);
    cmd_flush_native(&mut commands, "0");
    cmd_decompile_at(&mut commands, "0", &packed);
    cmd_deregister_program(&mut commands, "0");

    let armed = Rc::new(Cell::new(false));
    let source = Armed { oracle, armed: Rc::clone(&armed), mutate: after };
    let shared = Rc::new(RefCell::new(MockState::new(commands, source)));
    let reader = MockReader { shared: Rc::clone(&shared) };
    let writer = MockWriter { shared: Rc::clone(&shared) };
    let mut process = GhidraProcess::new(reader, writer);
    let mut asked = 0;
    for i in 0..6 {
        let status = process.read_command().unwrap_or_else(|e| panic!("command #{i} failed: {e:?}"));
        if i == 2 {
            armed.set(true);
            asked = shared.borrow().source.oracle.log.pcode_addrs.len();
        }
        assert_eq!(status, if i == 5 { 1 } else { 0 }, "command #{i} status");
    }
    let _ = process.into_inner();
    let state = match Rc::try_unwrap(shared) {
        Ok(cell) => cell.into_inner(),
        Err(_) => panic!("mock state still shared"),
    };
    let trace = trace_session(&state.from_process);
    let c = |i: usize| {
        parse_decompile_doc(trace.responses[i].payload.as_ref().expect("decompile payload"), &manager)
            .c_text
    };
    let walked = |asks: &[u64]| asks.iter().copied().filter(|a| WALKED.contains(a)).collect();
    let pcode = &state.source.oracle.log.pcode_addrs;
    (c(2), c(4), walked(&pcode[..asked]), walked(&pcode[asked..]))
}

fn entry_of(oracle: &SimOracle, binary: &Path) -> Address {
    oracle
        .prog
        .find_entry_by_name(START)
        .unwrap_or_else(|| panic!("{binary:?}: no function named {START}"))
        .addr
}

/// Nothing changed across the flush: the second decompile is the first, and it
/// decodes none of the walked instructions again.
#[test]
fn a_kept_callee_walk_gives_the_same_output_after_a_flush() {
    let (first, second, before, after) = drive(|_| {}, |_| {});
    assert_eq!(first, second);
    assert!(before.contains(&FRAMED), "the walk of outer never decoded framed: {before:x?}");
    assert!(after.is_empty(), "decoded walked code again after the flush: {after:x?}");
}

/// The host marks `framed`, which only the walk of `outer` reads, no-return
/// after the first decompile: the second decompile is the one a session that
/// saw it no-return from the start gives, not the first.
#[test]
fn a_changed_host_fact_walks_the_callee_again_after_a_flush() {
    let (first, changed, _, _) = drive(|_| {}, |o| {
        o.noreturn_overrides.insert(FRAMED);
    });
    let (fresh, ..) = drive(|o| {
        o.noreturn_overrides.insert(FRAMED);
    }, |_| {});
    assert!(first.contains("sub_4010d0(a0);"), "{first}");
    assert_ne!(first, fresh, "the no-return fact does not reach the output");
    assert_eq!(changed, fresh);
}
