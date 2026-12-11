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
    #[default]
    On,
}

/// The `loopexitcond` option parser.
pub struct OptionLoopExitCond;

impl OptionLoopExitCond {
    pub const NAME: &'static str = "loopexitcond";

    pub fn apply(&self, p1: &str) -> KunaResult<(LoopExitCond, String)> {
        match p1 {
            "on" | "" => Ok((LoopExitCond::On, "Loop exit tests print as the loop condition".to_string())),
            "off" => Ok((LoopExitCond::Off, "Loop exit tests print where they are structured".to_string())),
            other => Err(KunaError::parse(format!("Unknown loopexitcond value: {other} (expected off|on)"))),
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
        Some(Fold { embed, tests, rest: list[k..].to_vec() })
    }

    /// The fold of `BlockDoWhile` `dw` whose body is `if (t) break;` and the
    /// bottom test, if it has one.
    pub(crate) fn do_while_exit_fold(&self, fd: &Funcdata, dw: BlockId) -> Option<Fold> {
        let sb = fd.sblocks_ref();
        let body = sb.block(dw).get_block(0);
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
        Some(Fold { embed: None, tests: vec![(cond, true), (*latch, false)], rest: Vec::new() })
    }

    /// The test block of `if (t) break;` node `blk`: a one-arm `if` whose arm is
    /// a `break` and whose condition is a leaf printing only its test.
    fn break_test(&self, fd: &Funcdata, blk: BlockId) -> Option<BlockId> {
        let sb = fd.sblocks_ref();
        let node = sb.block(blk);
        if node.get_type() != BlockType::If
            || node.get_size() != 1
            || node.get_if_goto_target().is_none()
            || self.goto_rewrites.gototype(blk, node.get_if_goto_type()) != block_flags::f_break_goto
            || self.switch_plans.ifs.contains_key(&blk)
            || self.loop_tests.guards.contains_key(&blk)
        {
            return None;
        }
        let cond = node.get_block(0);
        let ops = self.leaf_printed_ops(fd, cond)?;
        (ops.len() == 1 && !sb.block(cond).is_unstructured_target()).then_some(cond)
    }

    /// `while (tests) { rest }` for the overflow `BlockWhileDo` or the
    /// `BlockDoWhile` `blk`.
    pub(crate) fn emit_exit_fold_loop(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, fold: Fold) {
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        self.emit_any_label_statement(fd, blk);
        for &(t, _) in &fold.tests {
            self.emit_comment_block_tree(fd, t);
        }
        self.emit.tag_line();
        self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.emit_exit_tests(fd, arch, &fold);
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

    /// The tests of `fold` joined by `&&`, each grouped as a chain clause.
    fn emit_exit_tests(&mut self, fd: &Funcdata, arch: &Architecture, fold: &Fold) {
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
                let pol = ReversePolish { tok: &tokens::BOOLEAN_AND, visited: 1, paren: false, op: None, id: 0, id2: 0 };
                self.emit_op(&pol);
            }
            let id = (i > 0).then(|| self.emit.open_group());
            if i == 0 {
                self.exit_embed = fold.embed;
            }
            self.chain_clause =
                chain.then_some(crate::kuna_chainassoc::ChainSlot { tok: &tokens::BOOLEAN_AND, clause: false });
            self.emit_block(fd, arch, t);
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
        let b = fd.obank().get(branch)?;
        if b.code() != OpCode::CPUI_CBRANCH {
            return None;
        }
        let constant = |vn: VarnodeId| fd.vbank().get(vn).is_some_and(|v| v.is_constant());
        let mut vn = b.get_in(1)?;
        for _ in 0..32 {
            if vn == x {
                return Some(x);
            }
            let v = fd.vbank().get(vn)?;
            if !v.is_implied() {
                return None;
            }
            let d = fd.obank().get(v.get_def()?)?;
            vn = match d.code() {
                OpCode::CPUI_BOOL_NEGATE
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_CAST
                | OpCode::CPUI_BOOL_AND
                | OpCode::CPUI_BOOL_OR => d.get_in(0)?,
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL => {
                    let (a, c) = (d.get_in(0)?, d.get_in(1)?);
                    match (constant(a), constant(c)) {
                        (false, true) => a,
                        (true, false) => c,
                        _ => return None,
                    }
                }
                _ => return None,
            };
        }
        None
    }
}

#[cfg(test)]
#[path = "kuna_loopexitcond/tests.rs"]
mod tests;
