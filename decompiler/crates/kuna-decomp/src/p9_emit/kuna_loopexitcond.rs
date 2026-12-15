//! (kuna `loopexitcond`) The exit tests that open a loop print as its condition.
//!
//! An unoptimized compiler lays `while ((c = f(x)) != -1 && !g(c)) body` out
//! as a call, a test that leaves the loop, a second test that leaves it and
//! the body.  The call makes the head block too long to print inside
//! `while (...)`, so the loop prints with upstream's overflow syntax, and the
//! second test prints as the first statement of the body:
//!
//! ```c
//! while( true ) {                     // while ((c = f(x)) != -1 && !g(c)) {
//!   c = f(x);                         //   body
//!   if (c == -1) break;               // }
//!   if (g(c)) break;
//!   body
//! }
//! ```
//!
//! Likewise `while (a && b);` is laid out as a test of `a` that leaves the
//! loop and a bottom test of `b`, and prints `do { if (!a) break; } while (b);`.
//!
//! `on` prints both as the source wrote them.  The rewrite is exact:
//!
//! * The head block of a `while( true )` loop prints either its test alone, or
//!   one statement `x = call(...)` and then a test whose first evaluated operand
//!   is that `x`, with only constants beside it in any operator that does not
//!   order its operands (`(x = f()) != -1`, `!(x = f())`,
//!   `(x = f()) == 0 || x == 10`).  The call then still runs once per test,
//!   before everything else the test reads, and `x` keeps its value after the
//!   loop.  The loop condition is that test negated, with the assignment in
//!   place of the first read of `x`.
//! * Each `if (t) break;` that opens the body and prints only its test joins
//!   it as `&& !t`; `&&` evaluates it on exactly the paths that reached it.
//!   `continue` re-evaluates the whole condition, as it re-ran the head.
//! * A `do` loop whose body is exactly `if (t) break;` followed by the bottom
//!   test `b`, both printing only their tests, prints `while (!t && b) {}`.
//! * A busy wait, a `do` loop whose body is one block printing `x = call(...)`
//!   and the bottom test, which reads `x` first as above, prints
//!   `while ((x = call(...)) != k) {}`: the call still runs before each test,
//!   the first one unconditionally. The same block is a source
//!   `do { x = f(); } while (x != k);` too, so only an `x` nothing but the test
//!   reads folds, the shape of `while (f() != k);`.
//! * A retry, a `do` loop whose body is only an inner `do { x = call(...); }
//!   while (a);` and the outer bottom test `b`, both reading `x` first, prints
//!   `do { x = call(...); } while (a || b);`: both loops go back to the call,
//!   and `b` runs exactly when `a` fails, as its only entry is from `a`.
//! * A `while( true )` loop whose body opens with `if (t) break;`, or with
//!   `if (t) return;` leaving a loop the void function ends with
//!   (`voidtailreturn break`), prints `while (!t) { rest }`: leaving that loop
//!   is returning.  A test that is an `&&`/`||` of leaves prints negated by
//!   De Morgan (`PrintC::negate_condition_ops`).
//!
//! `tail` also folds the exit tests that END a `do` loop's body in a function
//! compiled without optimization.  An unoptimizing compiler
//! lays `do { c = f(); } while (c != '\n' && c != -1);` out as the body, a test
//! that leaves the loop and the bottom test, which kuna structured as
//! `do { c = f(); if (c == 10) break; } while (c != -1);`.  `tail` prints the
//! body, then `while (!t && ... && b);`:
//!
//! * The folded `if (t) break;` statements are the last of the body, and only
//!   the first of them may print statements before its test; those stay the
//!   last statements of the body.  Each later test and the bottom test print
//!   only their tests, and each is reached only from the test before it, so
//!   no `continue` or `goto` enters the condition between two of its tests.
//!   `&&` then evaluates every test on exactly the paths that reached it, in
//!   the same order, after the same statements.
//! * A body that is only exit tests prints `while (!t && b) {}`, as above.
//!
//! An optimizing compiler leaves the same shape from a rotated `while` loop
//! whose body ends in `if (t) break;`, so `tail` leaves optimized code as
//! structured; `alltail` folds there too.  `calltail` (the default) is `tail`,
//! and in optimized code folds the loops whose last statement before the
//! first folded test is a call, `x = f(...);` or `f(...);`: a polled call
//! whose result the loop tests on its way out, as in `do { r = waitpid(...);
//! } while (r == -1 && errno == EINTR);`.  The fold itself is the same.
//!
//! Every test keeps its own expression; only the `!` of a negated test is
//! added, absorbed into a comparison where the printer can.  C output only.

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::block::{block_flags, BlockType};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::prettyprint::{Emit, MarkupRef, SyntaxHighlight};
use crate::printc::{tokens, PrintC};
use crate::printlanguage::{modifiers, ReversePolish};

/// The `loopexitcond` values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LoopExitCond {
    /// Print the loops as structured: `while( true )` and `do { if (t) break; } while (b);`.
    Off,
    /// Print the opening exit tests as the loop condition.
    On,
    /// `On`, and fold the exit tests that end a `do` loop's body into its
    /// condition in a function compiled without optimization.
    Tail,
    /// `Tail`, and in an optimized function the tail folds whose statement
    /// just before the first folded test is a call.
    #[default]
    CallTail,
    /// `Tail` in every function.
    AllTail,
}

impl LoopExitCond {
    /// Whether the exit tests that end a `do` loop's body fold in `fd`.
    pub(crate) fn folds_tail(self, fd: &Funcdata) -> bool {
        match self {
            LoopExitCond::Off | LoopExitCond::On => false,
            LoopExitCond::Tail => crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd),
            LoopExitCond::CallTail | LoopExitCond::AllTail => true,
        }
    }

    /// Whether a tail fold in `fd` needs a call just before its first test.
    pub(crate) fn tail_after_call_only(self, fd: &Funcdata) -> bool {
        self == LoopExitCond::CallTail && !crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd)
    }
}

/// The `loopexitcond` option parser.
pub struct OptionLoopExitCond;

impl OptionLoopExitCond {
    pub const NAME: &'static str = "loopexitcond";

    pub fn apply(&self, p1: &str) -> KunaResult<(LoopExitCond, String)> {
        match p1 {
            "calltail" | "" => Ok((
                LoopExitCond::CallTail,
                "Loop exit tests print as the loop condition, also at the end of an unoptimized do loop or after a call"
                    .to_string(),
            )),
            "tail" => Ok((
                LoopExitCond::Tail,
                "Loop exit tests print as the loop condition, also at the end of an unoptimized do loop".to_string(),
            )),
            "on" => Ok((LoopExitCond::On, "Loop exit tests that open a loop print as its condition".to_string())),
            "alltail" => Ok((
                LoopExitCond::AllTail,
                "Loop exit tests print as the loop condition, also at the end of a do loop".to_string(),
            )),
            "off" => Ok((LoopExitCond::Off, "Loop exit tests print where they are structured".to_string())),
            other => Err(KunaError::parse(format!(
                "Unknown loopexitcond value: {other} (expected off|on|tail|calltail|alltail)"
            ))),
        }
    }
}

/// How one loop prints with its exit tests as the condition.
pub(crate) struct Fold {
    /// The head statement `x = call(...)` printed inside the first test, and `x`.
    pub embed: Option<(OpId, VarnodeId)>,
    /// The condition's tests in order: the leaf block printing the test, and
    /// whether the test prints negated (it was the exit's).
    pub tests: Vec<(BlockId, bool)>,
    /// The body statements left after the folded tests.
    pub rest: Vec<BlockId>,
    /// The `return;` arms of the folded tests, which print nothing.
    pub dropped: Vec<BlockId>,
}

/// How a `do` loop prints with the exit tests that end its body as its condition.
pub(crate) struct TailFold {
    /// The body blocks before the folded tests.
    pub body: Vec<BlockId>,
    /// The leaf of the first folded test when it prints statements before its
    /// test: they end the body.
    pub head: Option<BlockId>,
    /// The condition's tests, as in [`Fold`]: the folded exit tests, negated,
    /// and the bottom test.
    pub tests: Vec<(BlockId, bool)>,
    /// The tests are joined by `||` (each one continues the loop) rather than `&&`.
    pub or: bool,
}

impl PrintC {
    /// The fold of overflow-syntax `BlockWhileDo` `wd`, if it has one.
    pub(crate) fn while_exit_fold(&self, fd: &Funcdata, wd: BlockId) -> Option<Fold> {
        let sb = fd.sblocks_ref();
        let node = sb.block(wd);
        if !node.has_overflow_syntax() || node.get_size() != 2 {
            return None;
        }
        let head = node.get_block(0);
        let mut ops = self.leaf_printed_ops(fd, head)?;
        let branch = ops.pop()?;
        let embed = match ops.as_slice() {
            [] => None,
            [stmt] => Some((*stmt, self.embedded_variable(fd, *stmt, branch)?)),
            _ => return None,
        };
        let mut tests = vec![(head, true)];
        let body = node.get_block(1);
        let list: Vec<BlockId> =
            if sb.block(body).get_type() == BlockType::Ls { sb.block(body).get_list().to_vec() } else { vec![body] };
        let mut k = 0;
        while k < list.len() {
            match self.break_test(fd, list[k]) {
                Some(cond) => tests.push((cond, true)),
                None => break,
            }
            k += 1;
        }
        Some(Fold { embed, tests, rest: list[k..].to_vec(), dropped: Vec::new() })
    }

    /// The fold of `BlockDoWhile` `dw` whose body is `if (t) break;` and the
    /// bottom test, if it has one.
    pub(crate) fn do_while_exit_fold(&self, fd: &Funcdata, dw: BlockId) -> Option<Fold> {
        let sb = fd.sblocks_ref();
        let body = sb.block(dw).get_block(0);
        if sb.block(body).get_type() == BlockType::Copy {
            return self.busy_wait_fold(fd, body);
        }
        if sb.block(body).get_type() != BlockType::Ls {
            return None;
        }
        let [first, latch] = sb.block(body).get_list() else {
            return None;
        };
        let cond = self.break_test(fd, *first)?;
        let latch_ops = self.leaf_printed_ops(fd, *latch)?;
        if latch_ops.len() != 1 || sb.block(*latch).is_unstructured_target() {
            return None;
        }
        Some(Fold { embed: None, tests: vec![(cond, true), (*latch, false)], rest: Vec::new(), dropped: Vec::new() })
    }

    /// The fold of a `do` loop whose body is the one leaf `body` printing
    /// `x = call(...)` and the bottom test, which reads `x` before anything
    /// else, when nothing but that test reads `x`'s variable:
    /// `while ((x = call(...)) != k) {}`.
    fn busy_wait_fold(&self, fd: &Funcdata, body: BlockId) -> Option<Fold> {
        let [stmt, branch] = self.leaf_printed_ops(fd, body)?[..] else {
            return None;
        };
        if fd.sblocks_ref().block(body).is_unstructured_target() {
            return None;
        }
        let x = self.embedded_variable(fd, stmt, branch)?;
        read_only_by_test(fd, x, branch).then(|| Fold { embed: Some((stmt, x)), tests: vec![(body, false)], rest: Vec::new(), dropped: Vec::new() })
    }

    /// The fold of `BlockDoWhile` `dw` whose body is only an inner `do` loop
    /// of one statement `x = call(...)` and the outer bottom test, both tests
    /// reading `x` first: `do { x = call(...); } while (x == a || x == b);`.
    pub(crate) fn nested_retry_fold(&self, fd: &Funcdata, dw: BlockId) -> Option<TailFold> {
        let sb = fd.sblocks_ref();
        let body = sb.block(dw).get_block(0);
        if sb.block(body).get_type() != BlockType::Ls {
            return None;
        }
        let [inner, outer] = *sb.block(body).get_list() else {
            return None;
        };
        if sb.block(inner).get_type() != BlockType::DoWhile || self.loop_tests.top.contains(&inner) {
            return None;
        }
        let leaf = sb.block(inner).get_block(0);
        let [stmt, branch] = self.leaf_printed_ops(fd, leaf)?[..] else {
            return None;
        };
        let x = self.embedded_variable(fd, stmt, branch)?;
        let [outer_branch] = self.leaf_printed_ops(fd, outer)?[..] else {
            return None;
        };
        if sb.block(leaf).is_unstructured_target()
            || sb.block(outer).is_unstructured_target()
            || !reads_first(fd, outer_branch, x)
        {
            return None;
        }
        // The outer test is reached only from the inner one.
        let (prev, next) = (sb.block(leaf).get_copy()?, sb.block(outer).get_copy()?);
        let bb = fd.bblocks_ref().block(next);
        if bb.size_in() != 1 || bb.get_in(0) != prev {
            return None;
        }
        Some(TailFold { body: Vec::new(), head: Some(leaf), tests: vec![(leaf, false), (outer, false)], or: true })
    }

    /// The fold of `BlockDoWhile` `dw` whose body ends in one or more
    /// `if (t) break;` before the bottom test, if it has one (`tail`).
    pub(crate) fn do_while_tail_fold(&self, fd: &Funcdata, dw: BlockId) -> Option<TailFold> {
        let sb = fd.sblocks_ref();
        let body = sb.block(dw).get_block(0);
        if sb.block(body).get_type() != BlockType::Ls {
            return None;
        }
        // The body in order, nested lists opened from the end as far as needed.
        let mut seq = sb.block(body).get_list().to_vec();
        let latch = seq.pop()?;
        if sb.block(latch).get_type() != BlockType::Copy || self.exit_leaf(fd, latch)? != 1 {
            return None;
        }
        // The trailing exit tests, last first; only the first may print statements.
        let mut tests = vec![(latch, false)];
        let mut head = None;
        // An `if (t) break;` whose condition is a list was opened: the leaf
        // ending that list is its test.
        let mut opened = false;
        while let Some(&last) = seq.last() {
            let node = sb.block(last);
            let cond = match node.get_type() {
                BlockType::Ls => {
                    seq.pop();
                    seq.extend_from_slice(node.get_list());
                    continue;
                }
                BlockType::Copy if opened => last,
                _ if opened => return None,
                BlockType::If => match self.break_if(fd, last) {
                    Some(cond) if sb.block(cond).get_type() == BlockType::Ls => {
                        seq.pop();
                        seq.extend_from_slice(sb.block(cond).get_list());
                        opened = true;
                        continue;
                    }
                    Some(cond) if sb.block(cond).get_type() == BlockType::Copy => cond,
                    _ => break,
                },
                _ => break,
            };
            let Some(printed) = self.exit_leaf(fd, cond) else {
                if opened {
                    return None;
                }
                break;
            };
            seq.pop();
            opened = false;
            tests.push((cond, true));
            if printed > 1 {
                head = Some(cond);
                break;
            }
        }
        if tests.len() < 2 {
            return None;
        }
        tests.reverse();
        // Each test after the first is reached only from the test before it.
        let basic = |leaf: BlockId| sb.block(leaf).get_copy();
        for pair in tests.windows(2) {
            let (prev, next) = (basic(pair[0].0)?, basic(pair[1].0)?);
            let bb = fd.bblocks_ref().block(next);
            if bb.size_in() != 1 || bb.get_in(0) != prev {
                return None;
            }
        }
        Some(TailFold { body: seq, head, tests, or: false })
    }

    /// (`calltail`) Whether the last statement `fold` leaves before its first
    /// test is a call: `x = f(...);`, `f(...);`, or a cast of the call.
    pub(crate) fn tail_follows_call(&self, fd: &Funcdata, fold: &TailFold) -> bool {
        let Some(leaf) = fold.head.or_else(|| fold.body.last().copied()) else {
            return false;
        };
        let Some(mut ops) = self.leaf_ops(fd, leaf) else {
            return false;
        };
        if ops.last().and_then(|&l| fd.obank().get(l)).is_some_and(|o| o.code() == OpCode::CPUI_CBRANCH) {
            ops.pop();
        }
        let is_call = |op: OpId| {
            fd.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
        };
        let Some(&last) = ops.last() else {
            return false;
        };
        if is_call(last) {
            return true;
        }
        let Some(o) = fd.obank().get(last) else {
            return false;
        };
        if !matches!(
            o.code(),
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_SUBPIECE | OpCode::CPUI_CAST
        ) {
            return false;
        }
        o.get_in(0)
            .and_then(|vn| fd.vbank().get(vn))
            .filter(|v| v.is_implied())
            .and_then(|v| v.get_def())
            .is_some_and(is_call)
    }

    /// The fold of `BlockInfLoop` `inf`, if it has one: the body opens with
    /// `if (t) break;`, or with `if (t) return;` that leaves a loop the void
    /// function ends with (`voidtailreturn break`).
    pub(crate) fn inf_exit_fold(&self, fd: &Funcdata, inf: BlockId) -> Option<Fold> {
        let sb = fd.sblocks_ref();
        let body = sb.block(inf).get_block(0);
        let list: Vec<BlockId> =
            if sb.block(body).get_type() == BlockType::Ls { sb.block(body).get_list().to_vec() } else { vec![body] };
        let (mut tests, mut dropped) = (Vec::new(), Vec::new());
        let mut k = 0;
        while k < list.len() {
            if let Some(cond) = self.break_test(fd, list[k]) {
                tests.push((cond, true));
            } else if let Some((cond, arm)) = self.return_exit_test(fd, list[k]) {
                tests.push((cond, true));
                dropped.push(arm);
            } else {
                break;
            }
            k += 1;
        }
        if tests.is_empty() {
            return None;
        }
        Some(Fold { embed: None, tests, rest: list[k..].to_vec(), dropped })
    }

    /// The test and arm of `if (t) return;` node `blk` when the arm is a leaf
    /// printing only a `return;` that leaves a loop the void function ends
    /// with, and the test prints only its condition.
    fn return_exit_test(&self, fd: &Funcdata, blk: BlockId) -> Option<(BlockId, BlockId)> {
        let sb = fd.sblocks_ref();
        let node = sb.block(blk);
        if node.get_type() != BlockType::If
            || node.get_size() != 2
            || node.get_if_goto_target().is_some()
            || self.switch_plans.ifs.contains_key(&blk)
            || self.loop_tests.guards.contains_key(&blk)
        {
            return None;
        }
        let (cond, arm) = (node.get_block(0), node.get_block(1));
        if !self.loop_exit_returns.contains(&arm) || sb.block(arm).is_unstructured_target() {
            return None;
        }
        let ret = crate::p9_emit::kuna_voidtailloop::bare_return(fd, arm)?;
        if crate::p9_emit::kuna_voidtailswitch::printed_ops(fd, arm)? != [ret] {
            return None;
        }
        self.test_only(fd, cond).then_some((cond, arm))
    }

    /// Whether condition `cond` prints only its test: a leaf, or a `&&`/`||`
    /// of such conditions.
    fn test_only(&self, fd: &Funcdata, cond: BlockId) -> bool {
        let node = fd.sblocks_ref().block(cond);
        match node.get_type() {
            BlockType::Copy => self.exit_leaf(fd, cond) == Some(1),
            BlockType::Condition => self.test_only(fd, node.get_block(0)) && self.test_only(fd, node.get_block(1)),
            _ => false,
        }
    }

    /// The test block of `if (t) break;` node `blk`: a one-arm `if` whose arm is
    /// a `break` and whose condition is a leaf printing only its test.
    fn break_test(&self, fd: &Funcdata, blk: BlockId) -> Option<BlockId> {
        let cond = self.break_if(fd, blk)?;
        (fd.sblocks_ref().block(cond).get_type() == BlockType::Copy && self.exit_leaf(fd, cond)? == 1).then_some(cond)
    }

    /// The condition component of `blk` when it is a one-arm `if` whose arm
    /// prints as `break`.
    fn break_if(&self, fd: &Funcdata, blk: BlockId) -> Option<BlockId> {
        let node = fd.sblocks_ref().block(blk);
        if node.get_type() != BlockType::If
            || node.get_size() != 1
            || node.get_if_goto_target().is_none()
            || self.goto_rewrites.gototype(blk, node.get_if_goto_type()) != block_flags::f_break_goto
            || self.switch_plans.ifs.contains_key(&blk)
            || self.loop_tests.guards.contains_key(&blk)
        {
            return None;
        }
        Some(node.get_block(0))
    }

    /// How many statements leaf `cond` prints, its closing test included, when
    /// it ends in its test and no `goto` targets it.
    fn exit_leaf(&self, fd: &Funcdata, cond: BlockId) -> Option<usize> {
        let ops = self.leaf_printed_ops(fd, cond)?;
        (!fd.sblocks_ref().block(cond).is_unstructured_target()).then_some(ops.len())
    }

    /// `while (tests) { rest }` for the overflow `BlockWhileDo` or the
    /// `BlockDoWhile` `blk`.
    pub(crate) fn emit_exit_fold_loop(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, fold: Fold) {
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        self.emit_any_label_statement(fd, blk);
        for &t in fold.tests.iter().map(|(t, _)| t).chain(&fold.dropped) {
            self.emit_comment_block_tree(fd, t);
        }
        self.emit.tag_line();
        self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.emit_exit_tests(fd, arch, &fold, &tokens::BOOLEAN_AND);
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id1);
        let indent = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        self.flush_eol_warnings();
        self.context.set_mod(modifiers::NO_BRANCH);
        let id2 = self.emit.begin_block(0);
        if !fold.rest.is_empty() {
            self.emit_block_list(fd, arch, &fold.rest);
        }
        self.emit.end_block(id2);
        self.emit.close_brace_indent(self.lang().kw_close_curly, indent);
        self.context.pop_mod();
    }

    /// `do { body } while (tests);` for the `BlockDoWhile` `blk`, or
    /// `while (tests) {}` when the body is only its tests.
    pub(crate) fn emit_tail_fold_loop(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, fold: TailFold) {
        if fold.body.is_empty() && fold.head.is_none() && !fold.or {
            self.emit_exit_fold_loop(fd, arch, blk, Fold { embed: None, tests: fold.tests, rest: Vec::new(), dropped: Vec::new() });
            return;
        }
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        self.emit_any_label_statement(fd, blk);
        self.emit.tag_line();
        self.emit.print(self.lang().kw_do, SyntaxHighlight::KeywordColor);
        let indent = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        self.context.push_mod();
        let id = self.emit.begin_block(0);
        self.context.set_mod(modifiers::NO_BRANCH);
        if !fold.body.is_empty() {
            self.emit_block_list(fd, arch, &fold.body);
        }
        if let Some(head) = fold.head {
            self.emit_block(fd, arch, head);
        }
        for &(t, _) in &fold.tests {
            if Some(t) != fold.head {
                self.emit_comment_block_tree(fd, t);
            }
        }
        self.emit.end_block(id);
        self.context.pop_mod();
        self.emit.close_brace_indent(self.lang().kw_close_curly, indent);
        self.emit.spaces(1, 0);
        self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let paren = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.context.set_mod(modifiers::ONLY_BRANCH);
        let tok = if fold.or { &tokens::BOOLEAN_OR } else { &tokens::BOOLEAN_AND };
        self.emit_exit_tests(fd, arch, &Fold { embed: None, tests: fold.tests, rest: Vec::new(), dropped: Vec::new() }, tok);
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, paren);
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.flush_eol_warnings();
        self.context.pop_mod();
    }

    /// The tests of `fold` joined by `tok` (`&&` or `||`), each grouped as a chain clause.
    fn emit_exit_tests(&mut self, fd: &Funcdata, arch: &Architecture, fold: &Fold, tok: &'static crate::printlanguage::OpToken) {
        let chain = fold.tests.len() > 1;
        for (i, &(t, negate)) in fold.tests.iter().enumerate() {
            self.context.push_mod();
            self.context.set_mod(modifiers::COMMA_SEPARATE | modifiers::LOOP_CONDITION);
            if negate {
                self.context.set_mod(modifiers::FALSEBRANCH);
            } else {
                self.context.unset_mod(modifiers::FALSEBRANCH);
            }
            if chain {
                self.mark_chain_operand(fd, t);
            } else {
                self.context.unset_mod(modifiers::CHAIN_OPERAND);
            }
            if i > 0 {
                let pol = ReversePolish { tok, visited: 1, paren: false, op: None, id: 0, id2: 0 };
                self.emit_op(&pol);
            }
            let id = (i > 0).then(|| self.emit.open_group());
            if i == 0 {
                self.exit_embed = fold.embed;
            }
            self.chain_clause =
                chain.then_some(crate::kuna_chainassoc::ChainSlot { tok, clause: false });
            // A negated `&&`/`||` condition prints by De Morgan.
            let negated = std::mem::replace(
                &mut self.negate_condition_ops,
                negate && fd.sblocks_ref().block(t).get_type() == BlockType::Condition,
            );
            self.emit_block(fd, arch, t);
            self.negate_condition_ops = negated;
            self.chain_clause = None;
            debug_assert!(self.exit_embed.is_none(), "loopexitcond: head assignment not printed");
            self.exit_embed = None;
            if let Some(id) = id {
                self.emit.close_group(id);
            }
            self.context.pop_mod();
        }
    }

    /// Print the embedded head statement `stmt` as `(x = call(...))`; a test
    /// that is the assignment alone keeps its parentheses, `while ((x = f()))`.
    pub(crate) fn push_embedded_assignment(&mut self, fd: &Funcdata, arch: &Architecture, stmt: OpId) {
        if self.rpn_is_empty() && self.chain_slot.is_none() {
            self.chain_slot = Some(crate::kuna_chainassoc::ChainSlot { tok: &tokens::BOOLEAN_AND, clause: false });
        }
        self.push_assignment_ir(fd, arch, stmt);
    }

    /// The variable `x` of head statement `stmt` when `stmt` is `x = call(...)`,
    /// possibly through a cast or extension, prints as a plain assignment, and
    /// `x`'s read in the test of `branch` is evaluated before anything else the
    /// test reads: the path to it passes only through comparisons whose other
    /// operand is a constant, `!`, casts and extensions, and the left operand
    /// of `&&`/`||`.
    pub(crate) fn embedded_variable(&self, fd: &Funcdata, stmt: OpId, branch: OpId) -> Option<VarnodeId> {
        let s = fd.obank().get(stmt)?;
        let call = |op: OpId| fd.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND));
        let calls = match s.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => true,
            // A float view of the value prints as a byte-array store.
            OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => s.get_in(0).is_some_and(|input| {
                fd.vbank().get(input).filter(|v| v.is_implied()).and_then(|v| v.get_def()).is_some_and(call)
                    && fd.vn_type_read_facing(input, stmt).get_metatype() != crate::dtype::type_metatype::TYPE_FLOAT
            }),
            _ => false,
        };
        if !calls
            || s.does_special_printing()
            || crate::kuna_stackbytes::assignment(fd, stmt).is_some()
            || crate::p9_emit::kuna_stackassign::assignment(fd, stmt).is_some()
        {
            return None;
        }
        let x = s.get_out()?;
        reads_first(fd, branch, x).then_some(x)
    }
}

/// Whether the test of `branch` reads `x` before anything else it reads:
/// the path from the test's root to that read passes only through `!`, casts
/// and extensions, the left operand of `&&`/`||`, and comparisons whose other
/// operand is a constant.
fn reads_first(fd: &Funcdata, branch: OpId, x: VarnodeId) -> bool {
    let Some(b) = fd.obank().get(branch).filter(|b| b.code() == OpCode::CPUI_CBRANCH) else {
        return false;
    };
    let constant = |vn: VarnodeId| fd.vbank().get(vn).is_some_and(|v| v.is_constant());
    let Some(mut vn) = b.get_in(1) else {
        return false;
    };
    for _ in 0..32 {
        if vn == x {
            return true;
        }
        let Some(d) = fd.vbank().get(vn).filter(|v| v.is_implied()).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d))
        else {
            return false;
        };
        let next = match d.code() {
            OpCode::CPUI_BOOL_NEGATE
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_CAST
            | OpCode::CPUI_BOOL_AND
            | OpCode::CPUI_BOOL_OR => d.get_in(0),
            OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL => match (d.get_in(0), d.get_in(1)) {
                (Some(a), Some(c)) => match (constant(a), constant(c)) {
                    (false, true) => Some(a),
                    (true, false) => Some(c),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let Some(next) = next else {
            return false;
        };
        vn = next;
    }
    false
}

/// Whether the only variable `x` belongs to is read nowhere but in the test
/// that `branch` prints: one instance, every read inside that expression.
fn read_only_by_test(fd: &Funcdata, x: VarnodeId, branch: OpId) -> bool {
    let Some(v) = fd.vbank().get(x) else {
        return false;
    };
    if v.get_high().and_then(|h| fd.high_bank().get(h)).is_none_or(|h| h.num_instances() != 1) {
        return false;
    }
    // The ops the printed test is made of: the branch and the implied
    // definitions below it.
    let mut expr = vec![branch];
    let mut stack: Vec<VarnodeId> = fd.obank().get(branch).and_then(|b| b.get_in(1)).into_iter().collect();
    while let Some(vn) = stack.pop() {
        let Some(def) = fd.vbank().get(vn).filter(|v| v.is_implied()).and_then(|v| v.get_def()) else {
            continue;
        };
        if expr.contains(&def) || expr.len() > 64 {
            continue;
        }
        expr.push(def);
        if let Some(op) = fd.obank().get(def) {
            stack.extend((0..op.num_input()).filter_map(|i| op.get_in(i)));
        }
    }
    v.descend_iter().all(|op| expr.contains(&op))
}

#[cfg(test)]
#[path = "kuna_loopexitcond/tests.rs"]
mod tests;
