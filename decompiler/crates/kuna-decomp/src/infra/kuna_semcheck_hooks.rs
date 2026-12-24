//! (kuna) What `kuna-semcheck` reads from the engine, a developer check that
//! runs a decompiled function against its machine code
//! (`decompiler/crates/kuna-semcheck/README.md`). Built only with the
//! `semcheck-hooks` feature, which no other crate turns on; each call into this
//! module carries that name.
//!
//! - A rule cap: every rule application of a decompile is counted, and
//!   [`Mode::Limit`] lets one rule apply only its first `allow` times. Every other
//!   rule and every action runs as usual, so the decompile completes.
//! - The register saves `varargsave` folded, to put back what `va_start` means.
//! - The entry stack pointer the IR assumes.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use crate::context::OpId;
use crate::funcdata::Funcdata;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Observe,
    Limit { rule: String, allow: u64 },
}

/// What an armed decompile applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// Applications per rule name.
    pub counts: BTreeMap<String, u64>,
    /// [`Mode::Limit`]: the op address of the limited rule's last application.
    pub last: Option<u64>,
    /// Every application's rule, in the order they were made.
    pub sequence: Vec<String>,
}

#[derive(Default)]
struct Cap {
    mode: Option<Mode>,
    record: Record,
    /// The address of the op the current rule attempt is on.
    at: u64,
}

/// The stores one `varargsave` fold removed: each register at the incoming
/// stack pointer plus a frame offset, the vector registers only when the
/// incoming `al` is nonzero.
#[derive(Clone, Debug, Default)]
pub struct Folded {
    /// The save area's offset from the incoming stack pointer; it spans
    /// [`SAVE_AREA`] bytes.
    pub area: i64,
    /// The `al` register: offset and size in the register space.
    pub al: (u64, u32),
    /// `(register offset, register size, frame offset, vector)` per store.
    pub stores: Vec<(u64, u32, i64, bool)>,
}

/// Bytes of the System V register save area: six general and eight vector
/// registers.
pub const SAVE_AREA: i64 = GP_AREA + 16 * 8;
const GP_AREA: i64 = 6 * 8;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static CAP: RefCell<Cap> = RefCell::default();
    /// The last fold of each function, by entry address.
    static FOLDS: RefCell<BTreeMap<u64, Folded>> = const { RefCell::new(BTreeMap::new()) };
}

/// Count the rule applications of the decompiles up to [`disarm`].
pub fn arm(mode: Mode) {
    CAP.with(|c| *c.borrow_mut() = Cap { mode: Some(mode), ..Cap::default() });
    ARMED.with(|a| a.set(true));
}

pub fn disarm() -> Record {
    ARMED.with(|a| a.set(false));
    CAP.with(|c| std::mem::take(&mut *c.borrow_mut()).record)
}

/// Whether `rule` may be tried on `op`.
pub(crate) fn allows(rule: &str, op: OpId, data: &Funcdata) -> bool {
    if !ARMED.with(Cell::get) {
        return true;
    }
    CAP.with(|c| {
        let mut c = c.borrow_mut();
        c.at = data.obank().get(op).map_or(0, |o| o.get_addr().get_offset());
        match &c.mode {
            Some(Mode::Limit { rule: r, allow }) if r == rule => c.record.counts.get(rule).copied().unwrap_or(0) < *allow,
            _ => true,
        }
    })
}

/// `rule` applied to the op [`allows`] was asked about.
pub(crate) fn applied(rule: &str) {
    if !ARMED.with(Cell::get) {
        return;
    }
    CAP.with(|c| {
        let mut c = c.borrow_mut();
        *c.record.counts.entry(rule.to_string()).or_default() += 1;
        c.record.sequence.push(rule.to_string());
        if matches!(&c.mode, Some(Mode::Limit { rule: r, .. }) if r == rule) {
            c.record.last = Some(c.at);
        }
    });
}

/// `varargsave` matched a prologue that saves the general argument registers
/// `gp` (by position) and the vector registers `xmm` (position, frame offset).
pub(crate) fn varargs_matched(fd: &Funcdata, area: i64, gp: impl Iterator<Item = u32>, xmm: &[(u32, i64)]) {
    let place = |name: &str| {
        let r = fd.get_arch().manage().register_lookup()?.probe_register(name)?;
        Some((r.offset, r.size as u32))
    };
    let folded = || {
        let mut stores = Vec::new();
        for k in gp {
            let (off, size) = place(["RDI", "RSI", "RDX", "RCX", "R8", "R9"].get(k as usize)?)?;
            stores.push((off, size, area + 8 * i64::from(k), false));
        }
        for &(j, frame) in xmm {
            let (off, size) = place(&format!("XMM{j}"))?;
            stores.push((off, size, frame, true));
        }
        stores.sort_unstable_by_key(|s| s.2);
        Some(Folded { area, al: place("AL")?, stores })
    };
    let entry = fd.get_address().get_offset();
    let folded = folded();
    FOLDS.with(|f| match folded {
        Some(folded) => f.borrow_mut().insert(entry, folded),
        None => f.borrow_mut().remove(&entry),
    });
}

/// The register saves `varargsave` removed from `fd`, on x86-64 System V.
pub fn vararg_folded(fd: &Funcdata) -> Option<Folded> {
    if !fd.kuna_vararg_save || fd.get_arch().vararg_save_aapcs64 {
        return None;
    }
    FOLDS.with(|f| f.borrow().get(&fd.get_address().get_offset()).cloned())
}

/// How far below a multiple of 16 the function's IR reads its entry stack
/// pointer (`kuna_framealign`): what a call pushes in a function a call enters
/// whose frame is not realigned, else 0. Every other reading the IR makes holds
/// at a multiple of 256.
pub fn assumed_entry_push(fd: &Funcdata) -> u64 {
    let push = fd.get_arch().stack_entry_push;
    if push == 0 || crate::kuna_framealign::frame_realigned(fd) || fd.kuna_frame_inherited {
        return 0;
    }
    // Asking for the alignment decides, once per function, whether a call enters it.
    crate::kuna_framealign::input_alignment(fd, 8);
    if fd.kuna_call_entered.get() == Some(true) { push } else { 0 }
}
