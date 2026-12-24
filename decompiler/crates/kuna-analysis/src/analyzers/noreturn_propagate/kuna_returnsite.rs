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
//! from its entry, with the pushed return address as the number it is, and asks at
//! each transfer of control whether the callee can still go back there:
//!
//!   * a `RETURN` or a jump to that address comes back, however the callee came by
//!     it: from its word, from a register, by writing the same value over it, or by
//!     naming the instruction after the call;
//!   * a `RETURN` or a jump to a number computed from the address and not equal to
//!     it leaves (`addl $5,(%esp); ret` skips the data after the call);
//!   * any other transfer leaves once the address is out of reach: in no register,
//!     and in no stack word at or above the stack pointer. While it is in reach, the
//!     code transferred to may still go back through it (`push %reg; ret` is a jump
//!     that leaves the address on top), and the scan ends. A direct branch with the
//!     address out of reach is followed, since its paths may name the address.
//!
//! So the three thunks compilers emit all leave: one overwrites the word (`mov
//! %reg,(%rsp); ret`), one drops it and returns through the word above it (`lea
//! 8(%rsp),%rsp; ret`, a target pushed by the thunk's caller), and one drops it
//! and jumps (`add $8,%rsp; jmp *%reg`). A `mov (%esp),%ebx; ret` PC thunk, a
//! frame, and an import stub's `jmp *slot` all come back. So does `call 1f; 1: pop
//! %ebx`, whose callee is the code after the call.
//!
//! A value the scan cannot name, such as part of the address or what an operation
//! the specification does not describe wrote, may be the address, so it counts as
//! in reach and concludes nothing.
//!
//! Only a call that pushes its return address is looked at, direct or through a
//! pointer the Listing resolved, which the p-code of the call instruction itself
//! says. A link register is not followed: ordinary code writes one before an
//! indirect call, and restores one from anywhere. The address is the call's own,
//! so a verdict is kept per call and callee.
//!
//! The scan ends at the first transfer with the address in reach, so a callee that
//! replaces its return address later, or through a pointer it computed, is assumed
//! to come back, as every callee was before.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::{calc_mask, sign_extend};
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use super::kuna_unread::Unread;
use crate::listing::kuna_pcode::{self, Op};
use crate::listing::model::Insn;
use crate::pass::AnalysisCtx;

/// How many instructions of a callee are read, over all its paths. The thunks take
/// two; the rest is room for a landing marker, a fence and register moves before
/// them.
const MAX_INSNS: usize = 16;

/// Which callees leave for somewhere else than the instruction after their call.
pub(crate) struct ReturnSites<'a> {
    engine: Option<Engine<'a>>,
    /// The verdict per call site and callee entry.
    verdicts: RefCell<BTreeMap<(u64, u64), bool>>,
    unread: Unread<'a>,
}

struct Engine<'a> {
    source: Source<'a>,
    sp: VarnodeData,
}

/// Where the scan reads instructions.
enum Source<'a> {
    Image { translate: &'a dyn Translate, code: Rc<AddrSpace> },
    /// Hand-built p-code, by address.
    #[cfg(test)]
    Listed(BTreeMap<u64, (u32, Vec<Op>)>),
}

impl<'a> ReturnSites<'a> {
    /// Every callee is assumed to come back.
    pub(crate) fn none() -> Self {
        ReturnSites { engine: None, verdicts: RefCell::default(), unread: Unread::none() }
    }

    pub(crate) fn of_image(ctx: &AnalysisCtx<'a>) -> Self {
        let engine = || {
            let stack = ctx.arch.manage().get_stack_space()?;
            if !stack.stack_grows_negative() {
                return None;
            }
            let sp = stack.get_spacebase(0).ok()?;
            let code = Rc::clone(ctx.arch.manage().get_default_code_space()?);
            Some(Engine {
                source: Source::Image { translate: ctx.arch.translate(), code },
                sp: VarnodeData { space: sp.space, offset: sp.offset, size: sp.size },
            })
        };
        ReturnSites { engine: engine(), verdicts: RefCell::default(), unread: Unread::of_image(ctx) }
    }

    /// The code the Listing has not read.
    pub(super) fn unread(&self) -> &Unread<'a> {
        &self.unread
    }

    /// Only the `(call site, callee)` pairs in `calls` leave.
    #[cfg(test)]
    pub(crate) fn leaving(calls: &[(u64, u64)]) -> Self {
        ReturnSites { engine: None, verdicts: RefCell::new(calls.iter().map(|&call| (call, true)).collect()), unread: Unread::none() }
    }

    /// Is a callee of the call `insn` at `site` seen to transfer control without
    /// the return address that call pushed?
    pub(crate) fn leaves(&self, site: u64, insn: &Insn) -> bool {
        insn.calls().iter().any(|&callee| {
            // `call 1f; 1: pop %ebx` drops the return address, and goes on after the call.
            if insn.fall_through == Some(callee) {
                return false;
            }
            if let Some(&known) = self.verdicts.borrow().get(&(site, callee)) {
                return known;
            }
            let verdict = self.engine.as_ref().is_some_and(|engine| engine.leaves(site, callee));
            if verdict && super::tracing() {
                eprintln!("noreturn-callee {callee:#x} does not come back to {site:#x}");
            }
            self.verdicts.borrow_mut().insert((site, callee), verdict);
            verdict
        })
    }
}

impl Engine<'_> {
    fn leaves(&self, site: u64, callee: u64) -> bool {
        // A probe must not write the context the Listing decoded under.
        let _scope = match &self.source {
            Source::Image { translate, .. } => translate.decode_context_scope(),
            #[cfg(test)]
            Source::Listed(_) => None,
        };
        let Some((len, call)) = self.decode(site) else { return false };
        let after = site.wrapping_add(len) & calc_mask(self.sp.size as i32);
        let Some(entered) = State::entered_by(&call, &self.sp, after) else { return false };
        let mut paths = vec![(callee, entered)];
        for _ in 0..MAX_INSNS {
            let Some((at, mut state)) = paths.pop() else { return false };
            if at == after {
                continue;
            }
            let Some((len, ops)) = self.decode(at) else { continue };
            let mut next = Some(at.wrapping_add(len));
            for op in &ops {
                match state.apply(op) {
                    Step::On => {}
                    Step::Left => return true,
                    Step::Unseen => {
                        next = None;
                        break;
                    }
                    Step::To(target) => {
                        next = Some(target);
                        break;
                    }
                    Step::Either(target) => paths.push((target, state.clone())),
                }
            }
            if let Some(next) = next {
                paths.push((next, state));
            }
        }
        // What is out of reach by now stays so.
        paths.iter().any(|(at, state)| *at != after && !state.in_reach())
    }

    fn decode(&self, vma: u64) -> Option<(u64, Vec<Op>)> {
        let decoded = match &self.source {
            Source::Image { translate, code } => kuna_pcode::decode(*translate, code, vma),
            #[cfg(test)]
            Source::Listed(insns) => insns.get(&vma).cloned().ok_or(kuna_pcode::NotDecoded::Length(0)),
        };
        match decoded {
            Ok((len, ops)) => Some((u64::from(len), ops)),
            Err(why) => {
                if super::tracing() {
                    eprintln!("noreturn-callee probe at {vma:#x} is not decoded: {why}");
                }
                None
            }
        }
    }
}

/// What a location holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    /// A number computed from the return address the call pushed, that address
    /// itself until the callee changes it.
    Return(u64),
    /// The stack pointer the callee was entered with, plus this.
    Stack(i64),
    /// A number the code states.
    Const(u64),
    /// A value that has nothing to do with the return address: another word of
    /// memory, a register as the caller left it, or a sum of such.
    Other,
    /// A value the scan cannot name: computed from the return address, or by an
    /// operation the specification does not describe.
    Unknown,
}

impl Val {
    /// Could code still work out the return address from this value?
    fn may_return(self) -> bool {
        matches!(self, Val::Return(_) | Val::Unknown)
    }

    fn number(self) -> Option<u64> {
        match self {
            Val::Return(n) | Val::Const(n) => Some(n),
            _ => None,
        }
    }

    /// What is left of a location `new` was written over a part of.
    fn partly(self, new: Val) -> Val {
        if self.may_return() || new.may_return() { Val::Unknown } else { Val::Other }
    }
}

/// What one operation does to the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    On,
    /// Control goes on at this address, the return address out of reach.
    To(u64),
    /// Control goes on at this address or after the operation, likewise.
    Either(u64),
    /// Control leaves for somewhere else than the instruction after the call.
    Left,
    /// Control goes back after the call, or somewhere the return address is still
    /// in reach, or the scan lost it.
    Unseen,
}

/// The registers, the temporaries and the stack words the callee wrote.
#[derive(Clone)]
struct State {
    sp: VarnodeData,
    /// The return address the call pushed.
    after: u64,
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

fn is_in(vn: &VarnodeData, kind: spacetype) -> bool {
    vn.space.as_ref().is_some_and(|space| space.get_type() == kind)
}

impl State {
    fn new(sp: &VarnodeData, after: u64) -> Self {
        State { sp: sp.clone(), after, held: vec![(sp.clone(), Val::Stack(0))], words: Vec::new() }
    }

    /// The state a callee starts in after the call instruction `call`, or `None`
    /// when that instruction does not push the address `after` it: its return
    /// address is in a register, or it is not a plain call.
    fn entered_by(call: &[Op], sp: &VarnodeData, after: u64) -> Option<Self> {
        let mut state = State::new(sp, after);
        for op in call {
            if matches!(op.opcode, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                let Val::Stack(top) = state.get(sp) else { return None };
                if state.word(top, sp.size) != Val::Const(after) {
                    return None;
                }
                let mut entry = State::new(sp, after);
                entry.words.push((0, sp.size, Val::Return(after)));
                return Some(entry);
            }
            if state.apply(op) != Step::On {
                return None;
            }
        }
        None
    }

    fn get(&self, vn: &VarnodeData) -> Val {
        if is_in(vn, spacetype::IPTR_CONSTANT) {
            return Val::Const(vn.offset & calc_mask(vn.size as i32));
        }
        // An untouched register is as the caller left it.
        let mut read = Val::Other;
        for (known, val) in &self.held {
            if !same_space(known, vn) || !overlap(known.offset, known.size, vn.offset, vn.size) {
                continue;
            }
            if known.offset == vn.offset && known.size == vn.size {
                return *val;
            }
            read = read.partly(*val);
        }
        read
    }

    fn set(&mut self, out: &VarnodeData, val: Val) {
        let mut written = false;
        for (known, held) in &mut self.held {
            if !same_space(known, out) || !overlap(known.offset, known.size, out.offset, out.size) {
                continue;
            }
            let whole = known.offset == out.offset && known.size == out.size;
            *held = if whole { val } else { held.partly(val) };
            written |= whole;
        }
        if !written {
            self.held.push((out.clone(), val));
        }
    }

    /// The `size`-byte stack word at `at`. One the callee has not written is the
    /// caller's.
    fn word(&self, at: i64, size: u32) -> Val {
        let mut read = Val::Other;
        for &(known, known_size, val) in &self.words {
            if !words_overlap(known, known_size, at, size) {
                continue;
            }
            if known == at && known_size == size {
                return val;
            }
            read = read.partly(val);
        }
        read
    }

    fn set_word(&mut self, at: i64, size: u32, val: Val) {
        let mut written = false;
        for (known, known_size, held) in &mut self.words {
            if !words_overlap(*known, *known_size, at, size) {
                continue;
            }
            let whole = *known == at && *known_size == size;
            *held = if whole { val } else { held.partly(val) };
            written |= whole;
        }
        if !written {
            self.words.push((at, size, val));
        }
    }

    /// Can code entered now still find the return address: in a register wide
    /// enough for it, or in a stack word at or above the stack pointer? The words
    /// below it are free for anything to overwrite.
    fn in_reach(&self) -> bool {
        let Val::Stack(top) = self.get(&self.sp) else { return true };
        let register = |vn: &VarnodeData| vn.size >= self.sp.size && is_in(vn, spacetype::IPTR_PROCESSOR);
        self.held.iter().any(|(vn, val)| val.may_return() && register(vn))
            || self.words.iter().any(|&(at, size, val)| val.may_return() && at.saturating_add(i64::from(size)) > top)
    }

    /// `step`, unless the code control goes to may still go back.
    fn out_of_reach(&self, step: Step) -> Step {
        if self.in_reach() { Step::Unseen } else { step }
    }

    fn apply(&mut self, op: &Op) -> Step {
        let arg = |state: &State, i: usize| op.ins.get(i).map_or(Val::Unknown, |vn| state.get(vn));
        match op.opcode {
            OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND => {
                return match arg(self, 0) {
                    Val::Return(to) | Val::Const(to) if to == self.after => Step::Unseen,
                    Val::Return(_) => Step::Left,
                    Val::Unknown => Step::Unseen,
                    Val::Stack(_) | Val::Const(_) | Val::Other => self.out_of_reach(Step::Left),
                };
            }
            OpCode::CPUI_CALL if op.ins.first().is_some_and(|to| to.offset == self.after) => return Step::Unseen,
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return self.out_of_reach(Step::Left),
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                // A constant is a branch within the instruction's own p-code.
                let Some(to) = op.ins.first().filter(|to| !is_in(to, spacetype::IPTR_CONSTANT)) else {
                    return Step::Unseen;
                };
                let conditional = op.opcode == OpCode::CPUI_CBRANCH;
                return self.out_of_reach(if conditional { Step::Either(to.offset) } else { Step::To(to.offset) });
            }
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
        let val = match op.opcode {
            OpCode::CPUI_LOAD => match arg(self, 1) {
                Val::Stack(at) => self.word(at, out.size),
                Val::Unknown => Val::Unknown,
                Val::Return(_) | Val::Const(_) | Val::Other => Val::Other,
            },
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => arg(self, 0),
            OpCode::CPUI_CALLOTHER => Val::Unknown,
            _ => {
                let ins: Vec<Val> = op.ins.iter().map(|vn| self.get(vn)).collect();
                computed(op.opcode, &ins, out.size)
            }
        };
        self.set(out, val);
        // Nothing after a stack pointer the scan cannot name is measurable.
        if matches!(self.get(&self.sp), Val::Stack(_)) { Step::On } else { Step::Unseen }
    }
}

/// The `size`-byte value `code` computes from `ins`.
fn computed(code: OpCode, ins: &[Val], size: u32) -> Val {
    let displacement = |k: u64| sign_extend(k as i64, 8 * size.clamp(1, 8) as i32 - 1);
    match (code, ins) {
        (OpCode::CPUI_INT_ADD, &[Val::Stack(at), Val::Const(k)] | &[Val::Const(k), Val::Stack(at)]) => {
            return Val::Stack(at.wrapping_add(displacement(k)));
        }
        (OpCode::CPUI_INT_SUB, &[Val::Stack(at), Val::Const(k)]) => {
            return Val::Stack(at.wrapping_sub(displacement(k)));
        }
        _ => {}
    }
    let returns = ins.iter().any(|val| val.may_return());
    let unnamed = if returns { Val::Unknown } else { Val::Other };
    let &[a, b] = ins else { return unnamed };
    let (Some(a), Some(b)) = (a.number(), b.number()) else { return unnamed };
    let number = match code {
        OpCode::CPUI_INT_ADD => a.wrapping_add(b),
        OpCode::CPUI_INT_SUB => a.wrapping_sub(b),
        OpCode::CPUI_INT_AND => a & b,
        OpCode::CPUI_INT_OR => a | b,
        OpCode::CPUI_INT_XOR => a ^ b,
        _ => return unnamed,
    } & calc_mask(size as i32);
    if returns { Val::Return(number) } else { Val::Const(number) }
}

#[cfg(test)]
#[path = "kuna_returnsite/tests.rs"]
mod tests;
