//! Core data model for the Listing/xref tier (design doc `docs/history/listing-tier-design.md` §2).
//!
//! Three sub-models behind one [`super::Listing`] facade: the instruction model
//! ([`Insn`]/[`FlowType`]/[`FlowKind`]/[`RawOp`]), the cross-reference model
//! ([`Reference`]/[`RefKind`]), and the discovered-function model
//! ([`DiscoveredFunction`]). [`CodeUnit`] is the program-partition projection.
//!
//! These are owned, flat structs produced by the recursive-descent walk
//! ([`super::walk`]); they never borrow the engine. The `FlowType` predicate set
//! is the faithful projection of Ghidra's `FlowType` (`typeop.rs`/`op.rs` flags),
//! derived once from the emitted p-code by [`super::classify::classify`], the
//! lifted copy of `p2_lift/flow.rs::xref_control_flow`.

use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

/// Immutable instruction text shared by records decoded on the same lane.
///
/// `Insn` and `InsnLite` expose this as a string-like value, while a lane-local
/// pool keeps repeated spellings from owning a separate allocation for every
/// instruction. The allocation strategy stays private to the Listing model.
#[derive(Clone, PartialEq, Eq)]
pub struct Mnemonic(Option<Arc<String>>);

impl Mnemonic {
    /// The decoded mnemonic text, or the empty string when assembly was not
    /// captured.
    pub fn as_str(&self) -> &str {
        self.0.as_deref().map_or("", String::as_str)
    }
}

impl Default for Mnemonic {
    fn default() -> Self {
        Self(None)
    }
}

impl Deref for Mnemonic {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for Mnemonic {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Mnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Mnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl From<&str> for Mnemonic {
    fn from(text: &str) -> Self {
        if text.is_empty() {
            Self::default()
        } else {
            Self(Some(Arc::new(text.to_owned())))
        }
    }
}

impl From<String> for Mnemonic {
    fn from(text: String) -> Self {
        if text.is_empty() {
            Self::default()
        } else {
            Self(Some(Arc::new(text)))
        }
    }
}

impl PartialEq<&str> for Mnemonic {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Keep the string length with the shared spelling so the handle in every
/// instruction takes one word. Borrowing lets the pool probe with a slice.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Spelling(Arc<String>);

impl std::borrow::Borrow<str> for Spelling {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// One mnemonic dictionary per serial walk or parallel decode lane.
#[derive(Clone, Default)]
pub(super) struct MnemonicPool {
    values: HashSet<Spelling>,
}

impl MnemonicPool {
    pub(super) fn intern(&mut self, text: &str) -> Mnemonic {
        if text.is_empty() {
            return Mnemonic::default();
        }
        if let Some(value) = self.values.get(text) {
            return Mnemonic(Some(Arc::clone(&value.0)));
        }
        let value = Arc::new(text.to_owned());
        self.values.insert(Spelling(Arc::clone(&value)));
        Mnemonic(Some(value))
    }
}

/// One decoded machine instruction. Owned; produced by the walker.
///
/// `len` is the fall-through byte length the SLEIGH decoder returned from
/// `one_instruction` — it already folds in delay slots (SPARC/MIPS), so
/// `addr + len` is the correct fall-through VMA (design §4.3 gotcha 3).
#[derive(Debug, Clone)]
pub struct Insn {
    /// `getMinAddress` — the instruction's VMA.
    pub addr: u64,
    /// Bytes consumed incl. delay slots (the `one_instruction` return value).
    pub len: u32,
    pub(crate) call_count: u32,
    /// `None` iff `!flow.has_fallthrough` (a terminal instruction).
    pub fall_through: Option<u64>,
    /// Flow class projected from the emitted p-code (NOT a separate API result).
    pub flow: FlowType,
    /// Static targets (`getFlows`), with direct calls before same-function branches.
    pub flows: Vec<u64>,
    /// The decoded mnemonic (from a capturing `AssemblyEmit`).
    pub mnemonic: Mnemonic,
    /// The decoded operand body — the `body` half of `AssemblyEmit::dump`
    /// (`MOV EDI,0x2` ⇒ mnemonic `MOV`, operands `EDI,0x2`). Populated on the
    /// real-ELF Listing path alongside `mnemonic`; the `noreturn_error` consumer
    /// reads it to recognise a `call error(status,…)` argument as a constant
    /// (edi/rdi = a nonzero literal ⇒ `error` never returns). Empty when the
    /// disassembly emit produced no operands.
    pub operands: String,
    /// Lazy: only `skipNOPS` / `isUsedForCalculation` need the raw ops, so the
    /// common case keeps this `None` (design §2.1 / §8).
    ///
    /// This field is the sole reason [`Insn`] is `!Send`: a [`RawOp`] carries a
    /// [`VarnodeData`], whose `space` is an `Option<Rc<AddrSpace>>`
    /// (`kuna-num/src/pcoderaw.rs`). `Send` is a property of the type, not of the
    /// runtime value, so an `Insn` with `pcode: None` is still `!Send` — a walker
    /// that wants to hand its instruction records to another thread must carry
    /// [`InsnLite`] instead and convert on arrival.
    pub pcode: Option<Box<Vec<RawOp>>>,
}

impl Insn {
    pub(crate) fn calls(&self) -> &[u64] {
        &self.flows[..self.call_count as usize]
    }

    pub(crate) fn branches(&self) -> &[u64] {
        &self.flows[self.call_count as usize..]
    }
}

/// The walk's actual per-instruction product: every [`Insn`] field except the
/// lazily-populated raw ops, which the walk never fills.
///
/// Plain data throughout, so a record can cross a thread boundary (see the
/// [`Insn::pcode`] note for why `Insn` itself cannot). `From<InsnLite>` is the
/// one conversion back, and it is the only place `pcode: None` is spelled.
#[derive(Debug, Clone)]
pub struct InsnLite {
    /// `getMinAddress` — the instruction's VMA.
    pub addr: u64,
    /// Bytes consumed incl. delay slots (the `one_instruction` return value).
    pub len: u32,
    pub(crate) call_count: u32,
    /// `None` iff `!flow.has_fallthrough` (a terminal instruction).
    pub fall_through: Option<u64>,
    /// Flow class projected from the emitted p-code.
    pub flow: FlowType,
    /// Static targets (`getFlows`), with direct calls before same-function branches.
    pub flows: Vec<u64>,
    /// The decoded mnemonic (empty when the walk captured no assembly).
    pub mnemonic: Mnemonic,
    /// The decoded operand body (empty when the walk captured no assembly).
    pub operands: String,
}

impl From<InsnLite> for Insn {
    fn from(lite: InsnLite) -> Insn {
        Insn {
            addr: lite.addr,
            len: lite.len,
            call_count: lite.call_count,
            fall_through: lite.fall_through,
            flow: lite.flow,
            flows: lite.flows,
            mnemonic: lite.mnemonic,
            operands: lite.operands,
            pcode: None,
        }
    }
}

// The `Send`-ness of `InsnLite` is the load-bearing property above, so assert it
// at compile time rather than trusting the field list to stay plain data.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<InsnLite>();
};

#[cfg(test)]
mod mnemonic_tests {
    use super::{Mnemonic, MnemonicPool};
    use std::sync::Arc;

    #[test]
    fn mnemonic_handles_fit_in_one_word() {
        assert_eq!(std::mem::size_of::<Mnemonic>(), std::mem::size_of::<usize>());
    }

    #[test]
    fn a_lane_reuses_spellings_and_owns_them_after_the_pool_drops() {
        let (first, second) = {
            let mut pool = MnemonicPool::default();
            (pool.intern("MOV"), pool.intern("MOV"))
        };

        assert_eq!(first, second);
        assert_eq!(first, "MOV");
        assert!(Arc::ptr_eq(
            first.0.as_ref().expect("nonempty mnemonic has shared text"),
            second
                .0
                .as_ref()
                .expect("nonempty mnemonic has shared text"),
        ));
        assert_eq!(first.as_str(), "MOV");
    }

    #[test]
    fn different_lanes_do_not_share_a_global_pool() {
        let mut first_lane = MnemonicPool::default();
        let mut second_lane = MnemonicPool::default();
        let first = first_lane.intern("BL");
        let second = second_lane.intern("BL");

        assert_eq!(first, second);
        assert!(!Arc::ptr_eq(
            first.0.as_ref().unwrap(),
            second.0.as_ref().unwrap(),
        ));
    }

    #[test]
    fn empty_text_has_no_allocation_and_owned_unicode_roundtrips() {
        let mut pool = MnemonicPool::default();
        let from_str = Mnemonic::from("");
        let from_string = Mnemonic::from(String::new());
        let interned = pool.intern("");
        assert_eq!(from_str, Mnemonic::default());
        assert_eq!(from_string, Mnemonic::default());
        assert_eq!(interned, Mnemonic::default());
        assert!(interned.0.is_none());

        let text = "指令_非常に長い_instruction".repeat(4);
        let mnemonic = Mnemonic::from(text.clone());
        assert_eq!(mnemonic.as_str(), text);
    }
}

/// Faithful projection of Ghidra's `FlowType` predicate set.
///
/// The predicates are derived once from the [`FlowKind`] (which itself is the
/// OpCode → flow-class projection), so this is the same bit-logic Ghidra uses
/// (`op.rs` `pcodeop_flags`), not a re-classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlowType {
    /// The flow class of the instruction.
    pub kind: FlowKind,
    /// CALL / CALLIND.
    pub is_call: bool,
    /// BRANCH / CBRANCH / BRANCHIND (any branch).
    pub is_jump: bool,
    /// RETURN (no fall-through, no static target).
    pub is_terminal: bool,
    /// Indirect/computed target (BRANCHIND / CALLIND).
    pub is_computed: bool,
    /// Indirect target (BRANCHIND / CALLIND).
    pub is_indirect: bool,
    /// CBRANCH (conditional — also falls through).
    pub is_conditional: bool,
    /// `true` unless the LAST op is BRANCH / BRANCHIND / RETURN (design §4.3).
    pub has_fallthrough: bool,
}

/// OpCode → flow-class projection (mirrors `typeop.rs` / `op.rs` flow flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlowKind {
    /// Emits ops; last op is not a flow break. Falls through.
    #[default]
    Fallthrough,
    /// Last op `CPUI_BRANCH` with a non-constant `in0`. No fall-through.
    UnconditionalBranch,
    /// `CPUI_CBRANCH` — also falls through.
    ConditionalBranch,
    /// `CPUI_BRANCHIND` — indirect, target unresolved. No fall-through.
    ComputedJump,
    /// `CPUI_CALL` — falls through.
    Call,
    /// `CPUI_CALLIND` — indirect, falls through.
    ComputedCall,
    /// `CPUI_CALLOTHER` — syscall/userop, falls through.
    CallOther,
    /// `CPUI_RETURN` — terminal.
    Return,
    /// Decode produced no flow effect at all (rare; treated as fall-through).
    Unimplemented,
}

/// Minimal captured p-code op (materialized only when [`Insn::pcode`] is set).
///
/// Carries just enough for a future `skipNOPS` / `isUsedForCalculation`
/// consumer: the opcode and the first input varnode.
#[derive(Debug, Clone)]
pub struct RawOp {
    /// The op's opcode.
    pub opcode: OpCode,
    /// The first input varnode, if any (`in0`).
    pub in0: Option<VarnodeData>,
}

/// The kind of a cross-reference edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    /// A CALL/CALLIND edge (callsite → callee entry).
    Call,
    /// A branch/jump/fall-through edge (intra-function control flow).
    Code,
    /// A data reference (reserved; not populated by the keystone — design §2.2).
    Data,
    /// A read of a data location (reserved).
    Read,
    /// A write to a data location (reserved).
    Write,
}

/// A cross-reference edge `from -> to`.
///
/// The keystone populates only [`RefKind::Call`] and [`RefKind::Code`] (control
/// flow); the data kinds and `op_index` are present for faithfulness (so the
/// type never changes if operand markup is ever revisited) — design §2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// Source VMA (the referencing instruction).
    pub from: u64,
    /// Target VMA (the referenced location).
    pub to: u64,
    /// The edge kind.
    pub kind: RefKind,
    /// Operand index (reserved for operand markup; mostly `None`).
    pub op_index: Option<u8>,
}

/// A function entry discovered (or seeded) by the walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFunction {
    /// The function entry VMA.
    pub entry: u64,
    /// Name from a funcsym / entry-name overlay; `None` ⇒ `sub_<addr>`.
    pub name: Option<String>,
    /// `true` iff seeded by a real funcsym (vs discovered via a CALL target).
    pub from_symbol: bool,
    /// Seeded from the no-return Known-list (refined by a future consumer).
    pub has_no_return: bool,
    /// From `callfixup` facts (skip-modeled-callees); `None` for the keystone.
    pub call_fixup: Option<String>,
}

/// The code/data partition class of a VMA (design §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeUnit {
    /// The start of a decoded instruction (carries the instruction's VMA).
    Instruction(u64),
    /// A typed data record (carries `(addr, len)`).
    Data(u64, u32),
    /// Neither code nor typed data inside an executable range.
    Undefined,
}
