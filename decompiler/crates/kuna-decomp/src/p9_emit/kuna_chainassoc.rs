//! (kuna `chainassoc`) Print a short-circuit chain the way C groups it.
//!
//! C parses `a && b && c` as `(a && b) && c`. kuna recovers a chain as a tree
//! and printed a right operand of the same operator in parentheses of its own,
//! `a && (b && c)`. The two spellings are the same program: `&&` evaluates its
//! right operand only when the left one is true, so both evaluate `a`, then `b`
//! when `a` holds, then `c` when `b` holds, and both are 1 exactly when all
//! three are non-zero; `||` is the same with false in place of true. `flat`
//! (the default) prints such a right operand without the parentheses that make
//! it a subtree, for a `BOOL_AND`/`BOOL_OR` expression and for a structured
//! condition whose second clause is a condition of the same operator or a test
//! whose expression is one; `tree` keeps them.
//!
//! Only the grouping parentheses go. A clause that prints a comma expression
//! keeps them, as does a right operand of the other operator, and a clause that
//! moves next to the chain operator and binds more loosely than it gets its own.

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::block::BlockType;
use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::prettyprint::Emit;
use crate::printc::{tokens, PrintC};
use crate::printlanguage::{modifiers, parentheses, OpToken, ReversePolish};

/// The `chainassoc` values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChainAssoc {
    /// A same-operator right operand keeps its parentheses: `a && (b && c)`.
    Tree,
    /// It prints without them: `a && b && c`.
    #[default]
    Flat,
}

impl ChainAssoc {
    pub fn as_str(self) -> &'static str {
        match self {
            ChainAssoc::Tree => "tree",
            ChainAssoc::Flat => "flat",
        }
    }
}

/// The `chainassoc` option parser.
pub struct OptionChainAssoc;

impl OptionChainAssoc {
    pub const NAME: &'static str = "chainassoc";

    pub fn apply(&self, p1: &str) -> KunaResult<(ChainAssoc, String)> {
        let mode = match p1 {
            "tree" => ChainAssoc::Tree,
            "flat" | "" => ChainAssoc::Flat,
            other => {
                return Err(KunaError::parse(format!("Unknown chainassoc value: {other} (expected tree|flat)")))
            }
        };
        Ok((mode, format!("Short-circuit chain grouping set to {}", mode.as_str())))
    }
}

/// Whether `op2`, opening the next operand of `top`, is a same-operator right
/// operand of `&&` or `||`.
pub(crate) fn same_chain_right(top: &ReversePolish, op2: &OpToken) -> bool {
    top.visited == 1
        && std::ptr::eq(top.tok, op2)
        && (std::ptr::eq(op2, &tokens::BOOLEAN_AND) || std::ptr::eq(op2, &tokens::BOOLEAN_OR))
}

/// Whether the first token `op2` of an expression printed as the right operand
/// of the chain operator `chain` needs parentheses.
pub(crate) fn chain_operand_paren(chain: &'static OpToken, op2: &OpToken) -> bool {
    let top = ReversePolish { tok: chain, visited: 1, paren: false, op: None, id: 0, id2: 0 };
    !same_chain_right(&top, op2) && parentheses(&top, op2, None)
}

/// An expression about to print to the right of the chain operator `tok` with
/// no parentheses opened around it: the RPN engine decides them at its first
/// token.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChainSlot {
    pub tok: &'static OpToken,
    /// A clause that kept its own parentheses (`a && (b)`): they go only for a
    /// same-operator expression. Otherwise a clause that printed bare, which
    /// takes them only when it binds more loosely than `tok`.
    pub clause: bool,
}

impl ChainSlot {
    /// Whether the expression whose first token is `op2` is parenthesized.
    pub(crate) fn paren(self, op2: &OpToken) -> bool {
        if self.clause {
            !std::ptr::eq(op2, self.tok)
        } else {
            chain_operand_paren(self.tok, op2)
        }
    }
}

impl PrintC {
    /// Whether same-operator right operands print without their parentheses.
    pub(crate) fn flat_chains(&self) -> bool {
        self.options.chain_assoc == ChainAssoc::Flat && self.out_lang == crate::kuna_lang::OutLang::C
    }

    /// Whether `blk` is a condition of operator `opc` that prints inline as a
    /// right operand: its first clause prints inline too, or is a condition in
    /// parentheses of its own, or a leaf printing only its test.
    fn inline_condition(&self, fd: &Funcdata, blk: BlockId, opc: OpCode) -> bool {
        let node = fd.sblocks_ref().block(blk);
        if node.get_type() != BlockType::Condition || condition_opcode(fd, blk) != opc {
            return false;
        }
        let first = node.get_block(0);
        match fd.sblocks_ref().block(first).get_type() {
            BlockType::Condition => true,
            BlockType::Copy => self.chain_leaf_branch(fd, first).is_some(),
            _ => false,
        }
    }

    /// Whether the leaf `blk` prints only a test whose expression may be an
    /// `opc` chain and is printed through the RPN engine: a same-operator
    /// boolean, or an unsigned comparison that `rangetest` may split.
    fn clause_leaf(&self, fd: &Funcdata, blk: BlockId, opc: OpCode) -> bool {
        let Some(op) = self.chain_leaf_branch(fd, blk).and_then(|b| fd.obank().get(b)) else {
            return false;
        };
        let Some(vn) = op.get_in(1).filter(|&vn| self.loop_tests.printed_as(vn).is_none()) else {
            return false;
        };
        fd.vbank()
            .get(vn)
            .filter(|v| v.is_implied() && !v.has_implied_field())
            .and_then(|v| v.get_def())
            .and_then(|def| fd.obank().get(def))
            .is_some_and(|def| {
                def.code() == opc || matches!(def.code(), OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL)
            })
    }

    /// The two clauses of condition `blk` joined by `tok`, without the
    /// parentheses around the whole. `right` when the chain is itself the
    /// inline right operand of a `tok` chain, so its first clause is too.
    pub(crate) fn emit_chain_clauses(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        blk: BlockId,
        tok: &'static OpToken,
        right: bool,
    ) {
        let node = fd.sblocks_ref().block(blk);
        let (b0, b1) = (node.get_block(0), node.get_block(1));
        let opc = condition_opcode(fd, blk);
        let flat = self.flat_chains();
        self.context.push_mod();
        self.mark_chain_operand(fd, b0);
        let head = self.range_chain_head.replace(tok);
        if right && self.inline_condition(fd, b0, opc) {
            self.emit_chain_clauses(fd, arch, b0, tok, true);
        } else {
            let bare = right && fd.sblocks_ref().block(b0).get_type() == BlockType::Copy;
            self.emit_chain_operand(fd, arch, b0, bare.then_some(ChainSlot { tok, clause: false }));
        }
        self.range_chain_head = head;
        self.context.pop_mod();
        self.context.push_mod();
        self.context.unset_mod(modifiers::ONLY_BRANCH);
        self.context.set_mod(modifiers::COMMA_SEPARATE);
        self.mark_chain_operand(fd, b1);
        let pol = ReversePolish { tok, visited: 1, paren: false, op: None, id: 0, id2: 0 };
        self.emit_op(&pol);
        let head = self.range_chain_head.take();
        if flat && self.inline_condition(fd, b1, opc) {
            let id = self.emit.open_group();
            self.emit_chain_clauses(fd, arch, b1, tok, true);
            self.emit.close_group(id);
        } else if flat && self.clause_leaf(fd, b1, opc) {
            let id = self.emit.open_group();
            self.emit_chain_operand(fd, arch, b1, Some(ChainSlot { tok, clause: true }));
            self.emit.close_group(id);
        } else {
            let id2 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
            if self.out_lang == crate::kuna_lang::OutLang::Go {
                self.emit_go_condition_expression(fd, arch, b1);
            } else {
                self.emit_block(fd, arch, b1);
            }
            self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id2);
        }
        self.range_chain_head = head;
        self.context.pop_mod();
    }

    /// One clause, with the parentheses `slot` decides when it has one.
    fn emit_chain_operand(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, slot: Option<ChainSlot>) {
        self.chain_slot = slot;
        self.emit_block(fd, arch, blk);
        self.chain_slot = None;
    }
}

/// The operator of condition `blk` (`&&` when it names none).
pub(crate) fn condition_opcode(fd: &Funcdata, blk: BlockId) -> OpCode {
    fd.sblocks_ref().block(blk).get_condition_opcode().unwrap_or(OpCode::CPUI_BOOL_AND)
}

#[cfg(test)]
#[path = "kuna_chainassoc/tests.rs"]
mod tests;
