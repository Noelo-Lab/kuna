//! (kuna) The truthy-condition presentation sub-stage — no upstream Ghidra
//! equivalent (DIV-36).
//!
//! In boolean contexts — an if/while/for/ternary condition, or an operand of
//! `&&`/`||`/`!` — a comparison against zero carries no information beyond the
//! value's own truthiness, and idiomatic C writes `if (expr)` / `if (!expr)`.
//! Upstream Ghidra always renders the explicit comparison (`if (x != 0)`,
//! `if (p == (char *)0x0)`).  kuna parameterizes the rendering:
//! `option truthycond on` elides the zero comparison in boolean contexts;
//! `off` restores the upstream explicit form; `ptrchain` is `on` except that a
//! bare pointer variable that is itself an operand of `&&`/`||` keeps its
//! comparison (`p != NULL && n`, `p == NULL || n`), unless the chain is a loop's
//! condition. `valuechain` (the default) also keeps it for a bare integer
//! variable wider than a byte that is not a plain `int` (`n != 0 && p`), in a
//! loop's condition too; a plain `int`, a `char` or a `bool` is the flag idiom
//! and stays bare.
//!
//! The rendering itself lives in [`crate::printc`]: the
//! [`crate::printlanguage::modifiers::CONDITION_CONTEXT`] mod bit marks
//! boolean contexts (set at the CBRANCH condition push, `&&`/`||` operands,
//! and `!` operands; scoped off across any non-boolean-preserving operator by
//! `op_push_ir`), and `op_binary_ir` consumes it at an INT_EQUAL/INT_NOTEQUAL
//! whose one eligible zero operand is elided (`truthy_other_operand`).  Float
//! compares, enum-typed zeros, and equate-named zeros are excluded; value
//! contexts (`v = (x != 0)`, `return x != 0`, call arguments) never normalize.
//! [`crate::printlanguage::modifiers::CHAIN_OPERAND`] marks the expression that
//! is a direct operand of a printed `&&`/`||`,
//! [`crate::printlanguage::modifiers::LOOP_CONDITION`] a loop's condition, and
//! [`PrintC::chain_keeps_comparison`] decides the exception.

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::marshal::ElementId;

use crate::block::BlockType;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::type_metatype::{TYPE_INT, TYPE_PTR, TYPE_PTRREL, TYPE_UINT, TYPE_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::printc::PrintC;
use crate::printlanguage::modifiers;

/// Marshaling element `<truthycond>` (kuna 4000+ range; 4113 = condfold,
/// 4114 retired — see kuna_condfold.rs).
pub const ELEM_TRUTHYCOND: ElementId = ElementId::new("truthycond", 4115);

/// The `truthycond` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruthyCond {
    /// The upstream explicit comparison everywhere.
    Off,
    /// The truthy form in every boolean context.
    On,
    /// The truthy form, except a bare pointer variable operand of `&&`/`||`
    /// outside a loop's condition.
    PtrChain,
    /// `PtrChain`, and also a bare integer variable operand of `&&`/`||` wider
    /// than a byte that is not a plain `int`, in any chain.
    ValueChain,
}

/// The class of a bare variable operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BareKind {
    Pointer,
    /// An integer of `size` bytes; `int` when it is a 4-byte signed integer.
    Integer { size: i32, int: bool },
}

/// (kuna) Truthy condition rendering: `truthycond on|off|ptrchain|valuechain` (DIV-36).
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionTruthyCond;

impl OptionTruthyCond {
    /// The option name.
    pub const NAME: &'static str = "truthycond";

    /// Parse the value; the caller performs the printer write
    /// ([`crate::printc::PrintCOptions::set_truthy_mode`]).
    pub fn apply(&self, p1: &str) -> KunaResult<(TruthyCond, String)> {
        let (mode, msg) = match p1 {
            "on" | "" => (TruthyCond::On, "turned on"),
            "off" => (TruthyCond::Off, "turned off"),
            "ptrchain" => (TruthyCond::PtrChain, "turned on, keeping pointer tests in && / || chains"),
            "valuechain" => (
                TruthyCond::ValueChain,
                "turned on, keeping pointer and non-flag integer tests in && / || chains",
            ),
            _ => return Err(KunaError::parse(format!("Unknown truthycond value: {p1} (on|off|ptrchain|valuechain)"))),
        };
        Ok((mode, format!("Truthy condition rendering {msg}")))
    }
}

impl PrintC {
    /// Mark the clause `blk` of a printed `&&`/`||` chain as a chain operand: a
    /// basic block's branch or a nested chain (which marks its own clauses).
    pub(crate) fn mark_chain_operand(&mut self, fd: &Funcdata, blk: BlockId) {
        if matches!(fd.sblocks_ref().block(blk).get_type(), BlockType::Copy | BlockType::Condition) {
            self.context.set_mod(modifiers::CHAIN_OPERAND);
        } else {
            self.context.unset_mod(modifiers::CHAIN_OPERAND);
        }
    }

    /// Whether the zero comparison of `vn`, read by `op` as a direct operand
    /// of a printed `&&`/`||`, keeps its explicit form: a pointer outside a
    /// loop's condition (`ptrchain`), and under `valuechain` an integer wider
    /// than a byte that is not a plain `int`, also in a loop's condition.
    pub(crate) fn chain_keeps_comparison(&self, fd: &Funcdata, vn: VarnodeId, op: OpId) -> bool {
        let mode = self.options.truthy_chain;
        if !matches!(mode, TruthyCond::PtrChain | TruthyCond::ValueChain) {
            return false;
        }
        match self.bare_variable_kind(fd, vn, op) {
            Some(BareKind::Pointer) => !self.context.is_set(modifiers::LOOP_CONDITION),
            Some(BareKind::Integer { size, int }) => mode == TruthyCond::ValueChain && size > 1 && !int,
            None => false,
        }
    }

    /// The class of `vn`, read by `op`, when it prints as a plain variable name
    /// whose declared type is a pointer or an integer (not a boolean, float or
    /// enum): not an expression, constant, partial or field access,
    /// address-of, or a global.
    pub(crate) fn bare_variable_kind(&self, fd: &Funcdata, vn: VarnodeId, op: OpId) -> Option<BareKind> {
        let vn = self.loop_tests.leaf(vn);
        let v = fd.vbank().get(vn)?;
        if v.is_implied() || v.is_constant() || v.is_annotation() || v.is_persist() {
            return None;
        }
        let (_, sym_off, sym_type) = v.get_high().and_then(|high| self.emitted_high_symbol(fd, high))?;
        if self.is_value_indirect_input(fd, vn) {
            return None;
        }
        let class = |meta| match meta {
            TYPE_PTR | TYPE_PTRREL => Some(true),
            TYPE_INT | TYPE_UINT | TYPE_UNKNOWN => Some(false),
            _ => None,
        };
        let ty = self.printed_operand_type(fd, vn, op);
        let pointer = class(ty.get_metatype())?;
        if ty.get_size() != v.get_size() {
            return None;
        }
        if let Some(st) = sym_type {
            if sym_off > 0 || st.get_size() != v.get_size() || class(st.get_metatype()) != Some(pointer) {
                return None;
            }
        }
        Some(match pointer {
            true => BareKind::Pointer,
            false => BareKind::Integer { size: v.get_size(), int: ty.get_metatype() == TYPE_INT && v.get_size() == 4 },
        })
    }
}

#[cfg(test)]
#[path = "kuna_truthycond/tests.rs"]
mod tests;
