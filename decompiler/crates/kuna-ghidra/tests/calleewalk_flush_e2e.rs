//! In Ghidra mode the host flushes after every function, and kuna keeps the
//! instructions its callee walks decoded and each walk's trace across the
//! flush (`kuna_calleepurge.rs`, `decode` and `traced_walk`). These drives
//! decompile the same x86-32 function on both sides of a flush and pin that
//! what was kept gives the output a fresh process gives: unchanged when nothing
//! changed, and the new answer when a host fact a walk read, or a callee's
//! bytes, changed in between.

#[path = "ghidra_sim/mod.rs"]
mod ghidra_sim;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
const DEPTH: &str = "calleedepth_pe_i386.exe";
const START: &str = "sub_4010e0";
const FRAMED: u64 = 0x4010a0;
/// `framed`'s `ret 4`.
const FRAMED_RET: u64 = 0x4010ae;
/// The code only the walk of `outer` decodes: `seh_prolog4` up to `framed`.
const WALKED: std::ops::Range<u64> = 0x401000..0x4010c0;

/// `forward` passes its own ECX to `obj_set`, which stores through ECX (see
/// `calleereginputs_pe_i386.asm`).
const REGINPUTS: &str = "calleereginputs_pe_i386.exe";
const FORWARD: &str = "sub_401050";
/// `obj_set`'s `mov [ecx],eax`.
const OBJ_SET_STORE: u64 = 0x401004;

/// `launch` calls `__security_check_cookie`, whose `jne` goes to a `jmp
/// __report_gsfailure` (see `gscookie_pe_i386.s`).
const GSCOOKIE: &str = "gscookie_pe_i386.exe";
const LAUNCH: &str = "sub_401000";
/// `__report_gsfailure`'s `sub esp,0x324`, part of the opening that makes it
/// a CRT's report.
const REPORT_FRAME: u64 = 0x401113;

fn fixture(name: &str) -> PathBuf {
    repo_root().join("decompiler/crates/kuna-analysis/tests/fixtures").join(name)
}

/// The sim oracle answering, and once armed `mutate` applied to every answer
/// of `after` (the program as the host has it after the flush; the same
/// oracle when `None`).
struct Armed<F: Fn(&mut SimOracle)> {
    oracle: SimOracle,
    after: Option<SimOracle>,
    armed: Rc<Cell<bool>>,
    mutate: F,
}

impl<F: Fn(&mut SimOracle)> AnswerSource for Armed<F> {
    fn respond(&mut self, doc: &[u8]) -> Vec<u8> {
        if !self.armed.get() {
            return self.oracle.respond(doc);
        }
        let oracle = self.after.as_mut().unwrap_or(&mut self.oracle);
        (self.mutate)(oracle);
        oracle.respond(doc)
    }
}

/// What one session gave: the C of the decompiles before and after the flush,
/// and the walked addresses getPcode was asked for before and after it.
struct Session {
    first: String,
    second: String,
    walked_before: BTreeSet<u64>,
    walked_after: BTreeSet<u64>,
}

/// registerProgram, decompileAt(target), flushNative, decompileAt(target),
/// deregisterProgram on the x86-32 PE `binary`, with `before` applied from the
/// start, and from the flush on the program `after` (if any) with `mutate`.
fn drive(
    binary: &Path,
    target: &str,
    before: impl FnOnce(&mut SimOracle),
    after: Option<&Path>,
    mutate: impl Fn(&mut SimOracle) + 'static,
) -> Session {
    let mut oracle = SimOracle::bootstrap(binary);
    before(&mut oracle);
    let entry = oracle
        .prog
        .find_entry_by_name(target)
        .unwrap_or_else(|| panic!("{binary:?}: no function named {target}"))
        .addr;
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
    let after = after.map(SimOracle::bootstrap);
    let source = Armed { oracle, after, armed: Rc::clone(&armed), mutate };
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
    let source = &state.source;
    let pcode = &source.oracle.log.pcode_addrs;
    let mut walked_after: BTreeSet<u64> = walked(&pcode[asked..]);
    if let Some(after) = &source.after {
        walked_after.extend(walked(&after.log.pcode_addrs));
    }
    Session { first: c(2), second: c(4), walked_before: walked(&pcode[..asked]), walked_after }
}

/// A copy of the x86-32 PE `binary` with `new` over the `old` bytes at virtual
/// address `va`, as a byte patch in Ghidra leaves the program.
fn patched(binary: &Path, va: u64, old: &[u8], new: &[u8]) -> PathBuf {
    let mut image = std::fs::read(binary).expect("fixture reads");
    let u16_at = |o: usize| u16::from_le_bytes([image[o], image[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(image[o..o + 4].try_into().unwrap()) as u64;
    let pe = u32_at(0x3c) as usize;
    let rva = va - u32_at(pe + 24 + 28);
    let table = pe + 24 + u16_at(pe + 20);
    let at = (0..u16_at(pe + 6))
        .map(|i| table + i * 40)
        .find(|&s| rva >= u32_at(s + 12) && rva < u32_at(s + 12) + u32_at(s + 16))
        .map(|s| (u32_at(s + 20) + rva - u32_at(s + 12)) as usize)
        .unwrap_or_else(|| panic!("{va:#x} is in no section of {binary:?}"));
    assert_eq!(&image[at..at + old.len()], old, "{binary:?} at {va:#x}");
    image[at..at + new.len()].copy_from_slice(new);
    let name = binary.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{va:x}.exe"));
    std::fs::write(&out, image).expect("patched copy writes");
    out
}

/// Nothing changed across the flush: the second decompile is the first, and it
/// decodes none of the walked instructions again.
#[test]
fn a_kept_callee_walk_gives_the_same_output_after_a_flush() {
    let run = drive(&fixture(DEPTH), START, |_| {}, None, |_| {});
    assert_eq!(run.first, run.second);
    assert!(run.walked_before.contains(&FRAMED), "the walk of outer never decoded framed: {:x?}", run.walked_before);
    assert!(run.walked_after.is_empty(), "decoded walked code again after the flush: {:x?}", run.walked_after);
}

/// The host marks `framed`, which only the walk of `outer` reads, no-return
/// after the first decompile: the second decompile is the one a session that
/// saw it no-return from the start gives, not the first.
#[test]
fn a_changed_host_fact_walks_the_callee_again_after_a_flush() {
    let changed = drive(&fixture(DEPTH), START, |_| {}, None, |o| {
        o.noreturn_overrides.insert(FRAMED);
    });
    let fresh = drive(&fixture(DEPTH), START, |o| {
        o.noreturn_overrides.insert(FRAMED);
    }, None, |_| {});
    assert!(changed.first.contains("sub_4010d0(a0);"), "{}", changed.first);
    assert_ne!(changed.first, fresh.first, "the no-return fact does not reach the output");
    assert_eq!(changed.second, fresh.first);
}

/// `framed`'s `ret 4` is patched to `ret 8` between the decompiles of `start`,
/// whose stack after `outer` follows from it: the second decompile reads the
/// patched bytes, as a fresh process does.
#[test]
fn a_patched_callee_return_reaches_the_next_decompile() {
    let patch = patched(&fixture(DEPTH), FRAMED_RET, &[0xc2, 0x04, 0x00], &[0xc2, 0x08, 0x00]);
    let run = drive(&fixture(DEPTH), START, |_| {}, Some(&patch), |_| {});
    let fresh = drive(&patch, START, |_| {}, None, |_| {});
    assert_ne!(run.first, fresh.first, "the patch does not reach the output");
    assert_eq!(run.second, fresh.first);
}

/// `obj_set`'s `mov [ecx],eax` is patched to `mov [eax],eax` between the
/// decompiles of `forward`: `obj_set` no longer reads ECX, and the second
/// decompile passes no `this`, as a fresh process does.
#[test]
fn a_patched_callee_register_read_reaches_the_next_decompile() {
    let fixture = fixture(REGINPUTS);
    let patch = patched(&fixture, OBJ_SET_STORE, &[0x89, 0x01], &[0x89, 0x00]);
    let run = drive(&fixture, FORWARD, |_| {}, Some(&patch), |_| {});
    let fresh = drive(&patch, FORWARD, |_| {}, None, |_| {});
    assert_ne!(run.first, fresh.first, "the patch does not reach the output");
    assert_eq!(run.second, fresh.first);
}

/// `__report_gsfailure`'s frame is patched to `sub esp,0x320` between the
/// decompiles of `launch`, so the cookie check's jump no longer reaches a CRT's
/// report. The walk of the check read that opening without decoding it; the
/// second decompile walks the check again, as a fresh process does.
#[test]
fn a_patched_gs_report_opening_reaches_the_next_decompile() {
    let fixture = fixture(GSCOOKIE);
    let patch = patched(&fixture, REPORT_FRAME, &[0x81, 0xec, 0x24, 0x03], &[0x81, 0xec, 0x20, 0x03]);
    let run = drive(&fixture, LAUNCH, |_| {}, Some(&patch), |_| {});
    let fresh = drive(&patch, LAUNCH, |_| {}, None, |_| {});
    assert_ne!(run.first, fresh.first, "the patch does not reach the output");
    assert_eq!(run.second, fresh.first);
}
