//! (kuna) Does a callee come back to the instruction after its call?
//!
//! The no-return rules follow a call to its fall-through, so they state that a
//! function never returns when everything after the call loops. That reads a
//! retpoline backwards:
//!
//! ```text
//!   thunk:  call 2f            ; pushes the address of 1
//!   1:      pause; lfence
//!           jmp 1b             ; only the CPU's speculation runs this
//!   2:      mov %r11,(%rsp)    ; the pushed address is now the target's
//!           ret                ; to the target, which returns to thunk's caller
//! ```
//!
//! The callee at 2 replaces the return address its call pushed, so the loop after
//! the call never runs, and the thunk does return. A caller that loses its code
//! after the call loses real code, so a rule may assume that a call comes back
//! only while nothing shows that its callee goes elsewhere.
//!
//! [`ReturnSites::leaves`] looks for that. It interprets the callee's own p-code
//! from its entry to its first transfer of control and asks whether the pushed
//! return address is still the way back there:
//!
//!   * a `RETURN` to that address comes back;
//!   * at any other transfer, whether the address still sits where the code
//!     transferred to will find it: at the top of the stack, or in the word the
//!     call pushed while the callee has a frame below it. A `RETURN` to another
//!     value is one: `push %reg; ret` is a jump that leaves the address on top.
//!
//! So the three thunks compilers emit all leave: one overwrites the word (`mov
//! %reg,(%rsp); ret`), one drops it and returns through the word above it (`lea
//! 8(%rsp),%rsp; ret`, a target pushed by the thunk's caller), and one drops it
//! and jumps (`add $8,%rsp; jmp *%reg`). A `mov (%esp),%ebx; ret` PC thunk, a
//! frame, and an import stub's `jmp *slot` all come back. So does `call 1f; 1: pop
//! %ebx`, whose callee is the code after the call.
//!
//! Only a call that pushes its return address is looked at, which the p-code of
//! the call instruction itself says. A link register is not followed: ordinary
//! code writes one before an indirect call, and restores one from anywhere.
//!
//! The scan ends at the first transfer, so a callee that replaces its return
//! address later, or through a pointer it computed, is assumed to come back, as
//! every callee was before.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::listing::model::Insn;
use crate::pass::AnalysisCtx;

/// How many instructions of a callee are read. The thunks take two; the rest is
/// room for a landing marker, a fence and register moves before them.
const MAX_INSNS: usize = 16;

/// Which callees leave for somewhere else than the instruction after their call.
pub(crate) struct ReturnSites<'a> {
    engine: Option<Engine<'a>>,
    /// The verdict per callee entry.
    verdicts: RefCell<BTreeMap<u64, bool>>,
}

struct Engine<'a> {
    translate: &'a dyn Translate,
    code: Rc<AddrSpace>,
    sp: VarnodeData,
}

impl<'a> ReturnSites<'a> {
    /// Every callee is assumed to come back.
    pub(crate) fn none() -> Self {
        ReturnSites { engine: None, verdicts: RefCell::default() }
    }

    pub(crate) fn of_image(ctx: &AnalysisCtx<'a>) -> Self {
        let engine = || {
            let stack = ctx.arch.manage().get_stack_space()?;
            if !stack.stack_grows_negative() {
                return None;
            }
            let sp = stack.get_spacebase(0).ok()?;
            Some(Engine {
                translate: ctx.arch.translate(),
                code: Rc::clone(ctx.arch.manage().get_default_code_space()?),
                sp: VarnodeData { space: sp.space, offset: sp.offset, size: sp.size },
            })
        };
        ReturnSites { engine: engine(), verdicts: RefCell::default() }
    }

    /// Only the callees in `entries` leave.
    #[cfg(test)]
    pub(crate) fn leaving(entries: &[u64]) -> Self {
        ReturnSites { engine: None, verdicts: RefCell::new(entries.iter().map(|&entry| (entry, true)).collect()) }
    }

    /// Is a callee of the call `insn` at `site` seen to transfer control without
    /// the return address that call pushed?
    pub(crate) fn leaves(&self, site: u64, insn: &Insn) -> bool {
        insn.calls().iter().any(|&callee| {
            // `call 1f; 1: pop %ebx` drops the return address, and goes on after the call.
            if insn.fall_through == Some(callee) {
                return false;
            }
            if let Some(&known) = self.verdicts.borrow().get(&callee) {
                return known;
            }
            let verdict = self.engine.as_ref().is_some_and(|engine| engine.leaves(site, callee));
            if verdict && super::tracing() {
                eprintln!("noreturn-callee {callee:#x} does not come back to {site:#x}");
            }
            self.verdicts.borrow_mut().insert(callee, verdict);
            verdict
        })
    }
}

impl Engine<'_> {
    fn leaves(&self, site: u64, callee: u64) -> bool {
        // A probe must not write the context the Listing decoded under.
        let _scope = self.translate.decode_context_scope();
        let Some((len, call)) = self.decode(site) else { return false };
        let Some(mut state) = State::entered_by(&call, &self.sp, site.wrapping_add(len)) else {
            return false;
        };
        let mut at = callee;
        for _ in 0..MAX_INSNS {
            let Some((len, ops)) = self.decode(at) else { return false };
            for op in &ops {
                match state.apply(op) {
                    Step::On => {}
                    Step::Left => return true,
                    Step::Unseen => return false,
                }
            }
            at = at.wrapping_add(len);
        }
        false
    }

    fn decode(&self, vma: u64) -> Option<(u64, Vec<Op>)> {
        let addr = Address::new(Rc::clone(&self.code), vma);
        let mut capture = Capture::default();
        let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.translate.one_instruction(&mut capture, &addr)
        }));
        match decoded {
            Ok(Ok(len)) if len > 0 => Some((len as u64, capture.0)),
            _ => None,
        }
    }
}

struct Op {
    code: OpCode,
    out: Option<VarnodeData>,
    ins: Vec<VarnodeData>,
}

#[derive(Default)]
struct Capture(Vec<Op>);

impl PcodeEmit for Capture {
    fn dump(&mut self, _addr: &Address, code: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData]) {
        self.0.push(Op { code, out: out.cloned(), ins: ins.to_vec() });
    }
}

/// What a location holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    /// The return address the call pushed.
    Return,
    /// The stack pointer the callee was entered with, plus this.
    Stack(i64),
    Const(u64),
    /// A value that has nothing to do with the return address: another word of
    /// memory, a register as the caller left it, or a sum of such.
    Other,
    /// A value the scan cannot name: computed from the return address, or by an
    /// operation the specification does not describe.
    Unknown,
}

/// What one operation does to the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    On,
    /// Control leaves the callee, or goes on in it, without the return address.
    Left,
    /// Control transfers with the return address in place, or the scan lost it.
    Unseen,
}

/// The registers, the temporaries and the stack words the callee wrote.
struct State {
    sp: VarnodeData,
    held: Vec<(VarnodeData, Val)>,
    words: Vec<(i64, u32, Val)>,
}

fn overlap(a: u64, a_size: u32, b: u64, b_size: u32) -> bool {
    a < b.saturating_add(u64::from(b_size)) && b < a.saturating_add(u64::from(a_size))
}

fn words_overlap(a: i64, a_size: u32, b: i64, b_size: u32) -> bool {
    a < b.saturating_add(i64::from(b_size)) && b < a.saturating_add(i64::from(a_size))
}

fn same_space(a: &VarnodeData, b: &VarnodeData) -> bool {
    matches!((&a.space, &b.space), (Some(x), Some(y)) if Rc::ptr_eq(x, y))
}

/// The value of an `n`-byte constant, as a displacement.
fn signed(value: u64, size: u32) -> i64 {
    let unused = 64 - 8 * size.clamp(1, 8);
    ((value << unused) as i64) >> unused
}

fn truncated(value: u64, size: u32) -> u64 {
    let unused = 64 - 8 * size.clamp(1, 8);
    (value << unused) >> unused
}

impl State {
    fn new(sp: &VarnodeData) -> Self {
        State { sp: sp.clone(), held: vec![(sp.clone(), Val::Stack(0))], words: Vec::new() }
    }

    /// The state a callee starts in after the call instruction `call`, or `None`
    /// when that instruction does not push the address `after` it: its return
    /// address is in a register, or it is not a plain call.
    fn entered_by(call: &[Op], sp: &VarnodeData, after: u64) -> Option<Self> {
        let mut state = State::new(sp);
        for op in call {
            if matches!(op.code, OpCode::CPUI_CALL) {
                let Val::Stack(top) = state.get(sp) else { return None };
                if state.word(top, sp.size) != Val::Const(truncated(after, sp.size)) {
                    return None;
                }
                let mut entry = State::new(sp);
                entry.words.push((0, sp.size, Val::Return));
                return Some(entry);
            }
            if state.apply(op) != Step::On {
                return None;
            }
        }
        None
    }

    fn get(&self, vn: &VarnodeData) -> Val {
        if vn.space.as_ref().is_some_and(|space| space.get_type() == spacetype::IPTR_CONSTANT) {
            return Val::Const(truncated(vn.offset, vn.size));
        }
        let mut overlapped = false;
        for (known, val) in &self.held {
            if !same_space(known, vn) {
                continue;
            }
            if known.offset == vn.offset && known.size == vn.size {
                return *val;
            }
            overlapped |= overlap(known.offset, known.size, vn.offset, vn.size);
        }
        // An untouched register is as the caller left it.
        if overlapped { Val::Unknown } else { Val::Other }
    }

    fn set(&mut self, out: &VarnodeData, val: Val) {
        for (known, held) in &mut self.held {
            if same_space(known, out) && overlap(known.offset, known.size, out.offset, out.size) {
                *held = Val::Unknown;
            }
        }
        match self.held.iter_mut().find(|(known, _)| {
            same_space(known, out) && known.offset == out.offset && known.size == out.size
        }) {
            Some((_, held)) => *held = val,
            None => self.held.push((out.clone(), val)),
        }
    }

    /// The `size`-byte stack word at `at`. One the callee has not written is the
    /// caller's.
    fn word(&self, at: i64, size: u32) -> Val {
        let mut overlapped = false;
        for &(known, known_size, val) in &self.words {
            if known == at && known_size == size {
                return val;
            }
            overlapped |= words_overlap(known, known_size, at, size);
        }
        if overlapped { Val::Unknown } else { Val::Other }
    }

    fn set_word(&mut self, at: i64, size: u32, val: Val) {
        let mut written = false;
        for (known, known_size, held) in &mut self.words {
            if !words_overlap(*known, *known_size, at, size) {
                continue;
            }
            let whole = *known == at && *known_size == size;
            *held = match *held {
                // Whatever is written over the return address, a return through
                // the word does not go back to the call.
                Val::Return if !whole || val != Val::Return => Val::Other,
                _ if whole => val,
                _ => Val::Unknown,
            };
            written |= whole;
        }
        if !written {
            self.words.push((at, size, val));
        }
    }

    /// Will code entered now find the return address where its own return reads it?
    fn way_back(&self) -> Step {
        let Val::Stack(top) = self.get(&self.sp) else { return Step::Unseen };
        // While the callee has a frame, the word its call pushed is above it.
        match self.word(top.max(0), self.sp.size) {
            Val::Return | Val::Unknown => Step::Unseen,
            Val::Stack(_) | Val::Const(_) | Val::Other => Step::Left,
        }
    }

    fn apply(&mut self, op: &Op) -> Step {
        let arg = |state: &State, i: usize| op.ins.get(i).map_or(Val::Unknown, |vn| state.get(vn));
        match op.code {
            OpCode::CPUI_RETURN => {
                return match arg(self, 0) {
                    Val::Return | Val::Unknown => Step::Unseen,
                    // The code returned to may still find the address on top.
                    Val::Stack(_) | Val::Const(_) | Val::Other => self.way_back(),
                };
            }
            // `pop %ecx; jmp *%ecx` returns to the call.
            OpCode::CPUI_BRANCHIND if arg(self, 0) == Val::Return => return Step::Unseen,
            OpCode::CPUI_BRANCH
            | OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND => return self.way_back(),
            OpCode::CPUI_STORE => {
                // A store through any other pointer is to an object of the
                // program, not to this word.
                if let (Val::Stack(at), Some(value)) = (arg(self, 1), op.ins.get(2)) {
                    self.set_word(at, value.size, self.get(value));
                }
                return Step::On;
            }
            _ => {}
        }
        let Some(out) = &op.out else { return Step::On };
        let val = match op.code {
            OpCode::CPUI_LOAD => match arg(self, 1) {
                Val::Stack(at) => self.word(at, out.size),
                Val::Unknown => Val::Unknown,
                Val::Return | Val::Const(_) | Val::Other => Val::Other,
            },
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => arg(self, 0),
            OpCode::CPUI_CALLOTHER => Val::Unknown,
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                let by = |k: u64| {
                    let k = signed(k, out.size);
                    if op.code == OpCode::CPUI_INT_SUB { k.wrapping_neg() } else { k }
                };
                match (arg(self, 0), arg(self, 1)) {
                    (Val::Stack(at), Val::Const(k)) => Val::Stack(at.wrapping_add(by(k))),
                    (Val::Const(k), Val::Stack(at)) if op.code == OpCode::CPUI_INT_ADD => {
                        Val::Stack(at.wrapping_add(by(k)))
                    }
                    (a, b) => computed(&[a, b]),
                }
            }
            _ => {
                let ins: Vec<Val> = op.ins.iter().map(|vn| self.get(vn)).collect();
                computed(&ins)
            }
        };
        self.set(out, val);
        // Nothing after a stack pointer the scan cannot name is measurable.
        if matches!(self.get(&self.sp), Val::Stack(_)) { Step::On } else { Step::Unseen }
    }
}

/// The value an operation computes from `ins`.
fn computed(ins: &[Val]) -> Val {
    if ins.iter().any(|val| matches!(val, Val::Return | Val::Unknown)) { Val::Unknown } else { Val::Other }
}

#[cfg(test)]
#[path = "kuna_returnsite/tests.rs"]
mod tests;
