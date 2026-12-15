//! Port of `decompiler/cpp/op.{hh,cc}` (W3, item `w3-ir-op`) — the `PcodeOp`
//! and `PcodeOpBank` classes: the lowest-level operation of the p-code IR and
//! its per-function container.
//!
//! ## ADR 0001 (IR arenas) realization
//!
//! The C++ `PcodeOp` is a heap object cross-referenced by raw pointers
//! (`output`/`inrefs` are `Varnode *`, `parent` is `BlockBasic *`, `opcode` is
//! `TypeOp *`) and it sits on **three** intrusive `std::list`s at once, each
//! tracked by a cached `list::iterator`:
//!
//!   - `basiciter`  — its position within the parent basic block,
//!   - `insertiter` — its position in the global alive/dead list,
//!   - `codeiter`   — its position in the per-op-code dispatch list.
//!
//! Per ADR 0001 the Rust port stores `PcodeOp`s in a `Funcdata`-owned slotmap
//! arena keyed by [`OpId`]; here [`PcodeOpBank`] owns that arena directly (the
//! bank *is* the op store, exactly as `VarnodeBank` is the varnode store).  The
//! three `list::iterator`s become prev/next **`OpId`** links stored on the node
//! and managed by a small [`IntrusiveList`] helper that
//! reproduces `std::list` `insert`/`erase`/`splice` order and the
//! iterator-stability the cached-iterator code relies on.  `output` becomes
//! `Option<VarnodeId>`. The first two nullable inputs live inline and a
//! vector holds any further slots. The opcode id selects a shared [`TypeOp`]
//! unless the caller supplied a custom descriptor.
//!
//! ## ADR 0002 (ordered containers) realization
//!
//! `optree` is a paged index ordered by address and unique time, as in
//! the C++ `PcodeOpTree = map<SeqNum,PcodeOp *>`. Its range queries preserve
//! the lower and upper bounds of `begin(addr)`, `end(addr)`, and `target`.
//! `uniqid` assigns each new op its `SeqNum::uniq`. Allocation order is
//! semantics (it drives `optree` ordering, hence iteration, hence rule
//! application), so the create paths are transcribed step for step.
//!
//! ## Cross-wave boundaries
//!
//! - `TypeOp` (W6): [`crate::context::TypeOp`] carries the `opcode`/`flags`/`name`
//!   slice `op.cc` touches.  The emulation+type-local methods (`collapse`,
//!   `executeSimple`, `outputTypeLocal`, `inputTypeLocal`) need the W6
//!   `OpBehavior`/`TypeFactory`; they are boundary-noted and take the behavior as an
//!   explicit argument or are deferred.
//! - `Varnode` (W3, already ported): the methods that read input/output varnode
//!   contents (`getSlot`, `getCseHash`, `getNZMaskLocal`, ...) take a
//!   `&VarnodeBank` and read through it — the Funcdata-mediated access of
//!   ADR 0001, with the bank standing in for the not-yet-ported `Funcdata`.
//! - `BlockBasic`/`FlowBlock` (W3 `block`, sibling, not yet ported): the
//!   control-flow methods (`nextOp`, `previousOp`, `target`, `compareOrder`,
//!   `isMoveable`, `setCopyImmed`, `hasCopyImmed`) and `IopSpace::printRaw`
//!   need the block graph; they are boundary-noted (`// STUB(W3-block)`) and live
//!   in `funcdata`/`funcdata_op` rather than here, or take a block accessor.

use super::kuna_opindex::OpIndex;

use kuna_base::address::{
    calc_mask, coveringmask, leastsigbit_set, mostsigbit_set, pcode_left, pcode_right, popcount,
    sign_extend_sized, Address, SeqNum,
};
use kuna_base::types::{int4, uint4, uintb, uintm, Wrap};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, TypeOp, VarnodeId};
use crate::varnode::VarnodeBank;

/// Boolean attributes (flags) that can be placed on a [`PcodeOp`].
///
/// Verbatim transcription of the C++ first anonymous `enum` in
/// `class PcodeOp` (`op.hh:72-107`).  These are stored in the op's `flags`
/// word; many are read publicly via the `is_*`/`get_*` query methods.
pub mod pcodeop_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;

    /// This instruction starts a basic block
    pub const startbasic: uint4 = 1;
    /// This instruction is a branch
    pub const branch: uint4 = 2;
    /// This instruction calls a subroutine
    pub const call: uint4 = 4;
    /// This instruction returns to caller
    pub const returns: uint4 = 0x8;
    /// This op cannot be collapsed further
    pub const nocollapse: uint4 = 0x10;
    /// This operation is dead
    pub const dead: uint4 = 0x20;
    /// special placeholder op (multiequal or indirect) or CPUI_COPY between
    /// different copies of same variable
    pub const marker: uint4 = 0x40;
    /// Boolean operation
    pub const booloutput: uint4 = 0x80;
    /// Set if condition must be false to take branch
    pub const boolean_flip: uint4 = 0x100;
    /// Set if fallthru happens on true condition
    pub const fallthru_true: uint4 = 0x200;
    /// Op is source of (one or more) CPUI_INDIRECTs
    pub const indirect_source: uint4 = 0x400;
    /// The first parameter to this op is a coderef
    pub const coderef: uint4 = 0x800;
    /// This op is the first in its instruction
    pub const startmark: uint4 = 0x1000;
    /// Used by many algorithms that need to detect loops or avoid repeats
    pub const mark: uint4 = 0x2000;
    /// Order of input parameters does not matter
    pub const commutative: uint4 = 0x4000;
    /// Evaluate as unary expression
    pub const unary: uint4 = 0x8000;
    /// Evaluate as binary expression
    pub const binary: uint4 = 0x10000;
    /// Cannot be evaluated (without special processing)
    pub const special: uint4 = 0x20000;
    /// Evaluate as ternary operator (or higher)
    pub const ternary: uint4 = 0x40000;
    /// Special form of COPY op for holding global values to (past) the end of
    /// the function
    pub const return_copy: uint4 = 0x80000;
    /// Op should not be directly printed as source
    pub const nonprinting: uint4 = 0x100000;
    /// instruction causes processor or process to halt
    pub const halt: uint4 = 0x200000;
    /// placeholder for bad instruction data
    pub const badinstruction: uint4 = 0x400000;
    /// placeholder for unimplemented instruction
    pub const unimplemented: uint4 = 0x800000;
    /// placeholder for previous call that doesn't exit
    pub const noreturn: uint4 = 0x1000000;
    /// ops at this address were not generated
    pub const missing: uint4 = 0x2000000;
    /// Loads or stores from a dynamic pointer into a spacebase
    pub const spacebase_ptr: uint4 = 0x4000000;
    /// Output varnode is created by indirect effect
    pub const indirect_creation: uint4 = 0x8000000;
    /// Output has been determined to be a 1-bit boolean value
    pub const calculated_bool: uint4 = 0x10000000;
    /// Op has a call specification associated with it
    pub const has_callspec: uint4 = 0x20000000;
    /// Op consumes or produces a ptr
    pub const ptrflow: uint4 = 0x40000000;
    /// CPUI_INDIRECT is caused by CPUI_STORE
    pub const indirect_store: uint4 = 0x80000000;
}

/// Additional boolean attributes (`addlflags`) of a [`PcodeOp`].
///
/// Verbatim transcription of the C++ second anonymous `enum` in
/// `class PcodeOp` (`op.hh:108-122`).  The kuna addition `canonical_lessequal`
/// lives at `0x1000`, the start of the kuna `addlflags` range (CLAUDE.md).
pub mod pcodeop_addlflags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;

    /// Does some special form of datatype propagation
    pub const special_prop: uint4 = 1;
    /// Op is marked for special printing
    pub const special_print: uint4 = 2;
    /// This op has been modified by the current action
    pub const modified: uint4 = 4;
    /// Warning has been generated for this op
    pub const warning: uint4 = 8;
    /// Treat this as \e incidental for parameter recovery algorithms
    pub const incidental_copy: uint4 = 0x10;
    /// Have we checked for cpool transforms
    pub const is_cpool_transformed: uint4 = 0x20;
    /// Stop data-type propagation into output from descendants
    pub const stop_type_propagation: uint4 = 0x40;
    /// Output varnode (of call) should not be removed if it is unread
    pub const hold_output: uint4 = 0x80;
    /// Output of \b this is root of a CONCAT tree
    pub const concat_root: uint4 = 0x100;
    /// Do not collapse \b this INDIRECT (via RuleIndirectCollapse)
    pub const no_indirect_collapse: uint4 = 0x200;
    /// If STORE collapses to a stack Varnode, force it to be unmapped
    pub const store_unmapped: uint4 = 0x400;
    /// Copy has propagated into input of \b this op
    pub const immed_copy: uint4 = 0x800;
    /// (kuna) INT_LESS/INT_SLESS produced by canonicalizing a LESSEQUAL
    /// (RuleIntLessEqual)
    pub const canonical_lessequal: uint4 = 0x1000;
    /// (kuna) This `CBRANCH` heads an if/else assignment *diamond* that the
    /// `iteregion` S8 pass selected for `?:` ternary rendering (angr
    /// `ITERegionConverter`).  Set by
    /// [`crate::p8_structure::kuna_iteregion`]'s `ActionIteRegion`; read by
    /// `PrintC::emit_block_if`, which emits `dest = cond ? A : B;` for the marked
    /// `if`.  Print-only: never affects the p-code, so with the option off (the
    /// pass never runs) the bit is never set and output is byte-identical.
    pub const kuna_iteregion: uint4 = 0x2000;
    /// (kuna) This `CBRANCH` terminates the condition of a `0`/`1` select diamond
    /// that the `iteboolean` S8 pass selected for boolean-assignment rendering.
    /// Set by [`crate::p8_structure::kuna_iteboolean`]'s `ActionIteBoolean`; read by
    /// `PrintC::emit_block_if`, which emits `dest = ( cond );` (or `dest = !( cond );`)
    /// for the marked `if`.  Print-only: never affects the p-code, so with the
    /// option off (the pass never runs) the bit is never set and output is
    /// byte-identical.
    pub const kuna_iteboolean: uint4 = 0x4000;
    /// (kuna) This extension is the one `narrowext` states for a narrow
    /// argument or return value: the bits it adds carry no information, so an
    /// unprototyped call or a return reading it consumes only the value it
    /// widens.  Set and read by [`crate::p4_calls::kuna_narrowext`].
    pub const kuna_narrowext: uint4 = 0x8000;
    /// (kuna) This RETURN's value was trimmed from a zero-extension that the
    /// calling convention would only perform for an unsigned type.  Set and read
    /// by [`crate::p5_types::kuna_zextreturn`].
    pub const kuna_zextreturn: uint4 = 0x10000;
    /// The x86-64 syscall ABI rewrite ran; survives removal of unused RAX output.
    pub const kuna_x64syscall: uint4 = 0x20000;
    /// (kuna) This COPY of zero is the fill a narrow write leaves in the upper
    /// half of a vector register, as decoded.  Set and read by
    /// [`crate::p4_calls::kuna_zerofillreturn`].
    pub const kuna_zerofill: uint4 = 0x40000;
    /// (kuna) This float comparison is the exact complement of a NaN-guarded
    /// flag, so no separate NaN test may be dropped against it.  Set by
    /// [`crate::p3_dataflow::kuna_floatnegation`]; read by `RuleIgnoreNan`.
    pub const kuna_exactfloat: uint4 = 0x80000;
    /// A COPY lowered from a physical stack LOAD, retaining its read provenance.
    pub const kuna_stack_read: uint4 = 0x100000;
    /// A floating storage-view COPY retaining a separate numerical integer result.
    pub const kuna_fpu_view_copy: uint4 = 0x200000;
    /// (kuna) Every trim of this RETURN's value, from the whole return register
    /// on, dropped only known-zero bits; on an INT_ZEXT, the extension that
    /// writes a narrowed call result back into its register.  Set and read by
    /// [`crate::p4_calls::kuna_narrowret`].
    pub const kuna_narrowret: uint4 = 0x400000;
    /// (kuna) Heritage left this op's read of its own output storage empty
    /// for renaming to fill, instead of linking a placeholder Varnode. Set and
    /// cleared within one heritage pass by
    /// [`crate::p3_dataflow::kuna_renamereads`].
    pub const kuna_rename_read: uint4 = 0x800000;
    /// Transient saved RBP in a summarized Rust callee, not a caller-reserved slot.
    pub const kuna_rustprobe_spill: uint4 = 0x1000000;
    /// (kuna `persistcalls`) This call guard of a persistent global is the one
    /// a following read sees, on a range some earlier call was left unguarded
    /// over. Set by `Heritage::guard_calls`; read by `RuleIndirectCollapse`.
    pub const kuna_persist_guard: uint4 = 0x2000000;
    /// (kuna `persistcalls`) This call guard of a persistent global reads the
    /// value from before a call left unguarded. Set by `Heritage::guard_calls`;
    /// a merge copy of its input or its collapse restarts the function.
    pub const kuna_persist_stale: uint4 = 0x4000000;
    /// (kuna `postinc`) This LOAD or STORE prints its pointer as `p++` and the
    /// increment after it prints nothing. Set by [`crate::p9_emit::kuna_postinc`].
    pub const kuna_postinc: uint4 = 0x8000000;
    /// (kuna `copiedconst`) This COPY or extension writes a constant its own
    /// instruction states, as decoded: no load, no register input. Set by the
    /// flow only while the option applies; read by [`crate::p4_calls::kuna_copiedconst`].
    pub const kuna_liftconst: uint4 = 0x10000000;
    /// (kuna) This COPY or OR writes a constant into the whole of an 8-byte
    /// return register through an instruction that names the whole register
    /// (`lea` to `rax`, `mov x0,#0xffffffff`), as decoded, or copies such a
    /// COPY's constant. Set and read by [`crate::p4_calls::kuna_wordreturn`].
    pub const kuna_widecopy: uint4 = 0x20000000;
    /// (kuna `heaprodatastring`) This builtin copy CALLOTHER replaced STOREs,
    /// so `ActionMarkImplied` keeps a LOAD that may read its destination ahead
    /// of it, as it would for those STOREs. Set by `HeapSequence::transform_rodata`
    /// for [`crate::p5_types::kuna_heaprodatastring`].
    pub const kuna_storecopy: uint4 = 0x40000000;
    /// (kuna `repstring frame`) This copy or fill builtin writes a constant
    /// range of the function's own frame, so heritage guards that range across
    /// it and the frame layout keeps the range one array. Set by
    /// [`crate::p3_dataflow::kuna_repstring`].
    pub const kuna_framebuiltin: uint4 = 0x80000000;
}

// ---------------------------------------------------------------------------
// IntrusiveList — std::list<PcodeOp*> realized as prev/next OpId links
// ---------------------------------------------------------------------------

/// One op's membership links in the block and insertion lists
/// (ADR 0001).  Each pair is the `std::list::iterator` the C++ caches, encoded
/// as the neighbouring [`OpId`]s; `None` marks a list end (the sentinel the C++
/// `std::list` provides).  An op that is not on a given list has both links
/// `None` *and* the bank's head/tail for that list does not reference it.
#[derive(Debug, Clone, Default)]
struct IntrusiveLinks {
    /// Previous op in the basic-block list (C++ `basiciter` predecessor)
    basic_prev: Option<OpId>,
    /// Next op in the basic-block list (C++ `basiciter` successor)
    basic_next: Option<OpId>,
    /// Previous op in the alive/dead list (C++ `insertiter` predecessor)
    insert_prev: Option<OpId>,
    /// Next op in the alive/dead list (C++ `insertiter` successor)
    insert_next: Option<OpId>,
}

/// Only wide inputs, non-standard descriptors and opcode lists need this storage.
#[derive(Debug, Clone, Default)]
struct OpDetails {
    extra_inputs: smallvec::SmallVec<[Option<VarnodeId>; 1]>,
    custom_opcode: Option<Box<TypeOp>>,
    /// Previous op in the per-op-code list (C++ `codeiter` predecessor)
    code_prev: Option<OpId>,
    /// Next op in the per-op-code list (C++ `codeiter` successor)
    code_next: Option<OpId>,
}

/// Which of the three intrusive lists a link operation addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    /// Basic-block position list (`basiciter`).  STUB(W3-block): the per-block
    /// list head/tail belongs to `block`/`funcdata_block`; the membership links
    /// live on the op here and are driven through
    /// [`PcodeOp::set_basic_prev`]/[`PcodeOp::set_basic_next`].  Unused in the
    /// op crate alone (its only consumer is the not-yet-ported block wave + the
    /// in-module test), hence the allow.
    #[allow(dead_code)]
    Basic,
    /// Global alive/dead list (`insertiter`)
    Insert,
    /// Per-op-code dispatch list (`codeiter`)
    Code,
}

/// A doubly-linked intrusive list over the op arena, reproducing the
/// `std::list<PcodeOp *>` whose iterators the C++ caches on each op.
///
/// The list owns only its `head`/`tail` [`OpId`] sentinels; the prev/next links
/// live on each op (selected by [`ListKind`]).  This gives
/// O(1) `push_back`/`insert_after`/`erase`/`splice` with the exact ordering and
/// iterator-stability of `std::list`, which the bank's cached-iterator code
/// (`markAlive`/`markDead`/`insertAfterDead`/`moveSequenceDead`) relies on.
#[derive(Debug, Clone, Default)]
struct IntrusiveList {
    /// First op (C++ `list::begin()`), or `None` when empty
    head: Option<OpId>,
    /// Last op (C++ `--list::end()`), or `None` when empty
    tail: Option<OpId>,
    /// Element count (C++ `list::size()`)
    len: usize,
}

impl PcodeOp {
    fn details_mut(&mut self) -> &mut OpDetails {
        self.details.get_or_insert_with(Default::default)
    }

    fn tail_mut(&mut self) -> &mut smallvec::SmallVec<[Option<VarnodeId>; 1]> {
        &mut self.details_mut().extra_inputs
    }

    /// Borrow the (prev, next) link pair for the given list kind.
    fn neighbours(&self, kind: ListKind) -> (Option<OpId>, Option<OpId>) {
        match kind {
            ListKind::Basic => (self.links.basic_prev, self.links.basic_next),
            ListKind::Insert => (self.links.insert_prev, self.links.insert_next),
            ListKind::Code => self.details.as_ref().map_or((None, None), |d| (d.code_prev, d.code_next)),
        }
    }
    /// Set the previous-link for the given list kind.
    fn set_prev(&mut self, kind: ListKind, v: Option<OpId>) {
        match kind {
            ListKind::Basic => self.links.basic_prev = v,
            ListKind::Insert => self.links.insert_prev = v,
            ListKind::Code => {
                if v.is_some() || self.details.is_some() {
                    self.details_mut().code_prev = v;
                }
            }
        }
    }
    /// Set the next-link for the given list kind.
    fn set_next(&mut self, kind: ListKind, v: Option<OpId>) {
        match kind {
            ListKind::Basic => self.links.basic_next = v,
            ListKind::Insert => self.links.insert_next = v,
            ListKind::Code => {
                if v.is_some() || self.details.is_some() {
                    self.details_mut().code_next = v;
                }
            }
        }
    }
}

impl IntrusiveList {
    /// Number of elements (C++ `list::size`).
    fn len(&self) -> usize {
        self.len
    }

    /// Insert `op` at the end (C++ `list.insert(list.end(), op)` /
    /// `push_back`).  `op` must not already be on this list.
    fn push_back(&mut self, arena: &mut OpArena, kind: ListKind, op: OpId) {
        let prev = self.tail;
        arena[op].set_prev(kind, prev);
        arena[op].set_next(kind, None);
        match prev {
            Some(p) => arena[p].set_next(kind, Some(op)),
            None => self.head = Some(op),
        }
        self.tail = Some(op);
        self.len += 1;
    }

    /// Insert `op` immediately after the node `after` (C++ idiom
    /// `iter = after->iter; ++iter; list.insert(iter, op)`).  `after` must be on
    /// the list; `op` must not.
    fn insert_after(&mut self, arena: &mut OpArena, kind: ListKind, after: OpId, op: OpId) {
        let next = arena[after].neighbours(kind).1;
        arena[op].set_prev(kind, Some(after));
        arena[op].set_next(kind, next);
        arena[after].set_next(kind, Some(op));
        match next {
            Some(n) => arena[n].set_prev(kind, Some(op)),
            None => self.tail = Some(op),
        }
        self.len += 1;
    }

    /// Unlink `op` from the list (C++ `list.erase(op->iter)`).  `op` must be on
    /// the list; its links are cleared.
    fn erase(&mut self, arena: &mut OpArena, kind: ListKind, op: OpId) {
        let (prev, next) = arena[op].neighbours(kind);
        match prev {
            Some(p) => arena[p].set_next(kind, next),
            None => self.head = next,
        }
        match next {
            Some(n) => arena[n].set_prev(kind, prev),
            None => self.tail = prev,
        }
        arena[op].set_prev(kind, None);
        arena[op].set_next(kind, None);
        self.len -= 1;
    }

    /// Splice the inclusive range `[first, last]` out of `self` and reinsert it
    /// immediately before `pos` (C++ `list.splice(pos, list, first, last)` where
    /// the C++ `last` is one past `lastop`).  All nodes stay on the same list
    /// (this models the single-list `moveSequenceDead` splice); the element
    /// count is unchanged.
    ///
    /// Precondition (matching the C++ caller's degenerate-move guard): `pos` is
    /// not already the node right after `last`, i.e. this is a real move.
    fn splice_range(
        &mut self,
        arena: &mut OpArena,
        kind: ListKind,
        first: OpId,
        last: OpId,
        pos: Option<OpId>,
    ) {
        // Detach [first, last] from its current position.
        let before = arena[first].neighbours(kind).0;
        let after = arena[last].neighbours(kind).1;
        match before {
            Some(b) => arena[b].set_next(kind, after),
            None => self.head = after,
        }
        match after {
            Some(a) => arena[a].set_prev(kind, before),
            None => self.tail = before,
        }
        // Reinsert [first, last] before `pos`.
        let new_prev = match pos {
            Some(p) => arena[p].neighbours(kind).0,
            None => self.tail,
        };
        arena[first].set_prev(kind, new_prev);
        match new_prev {
            Some(np) => arena[np].set_next(kind, Some(first)),
            None => self.head = Some(first),
        }
        arena[last].set_next(kind, pos);
        match pos {
            Some(p) => arena[p].set_prev(kind, Some(last)),
            None => self.tail = Some(last),
        }
    }

    /// Clear the list head/tail/len (C++ `list::clear`).
    fn clear(&mut self) {
        self.head = None;
        self.tail = None;
        self.len = 0;
    }

    /// Iterate the op ids in list order (C++ `for(iter=begin;iter!=end;++iter)`).
    fn iter<'a>(&self, arena: &'a OpArena, kind: ListKind) -> IntrusiveIter<'a> {
        IntrusiveIter { arena, kind, cur: self.head }
    }
}

/// Forward iterator over an [`IntrusiveList`] (C++ `list::const_iterator`).
struct IntrusiveIter<'a> {
    arena: &'a OpArena,
    kind: ListKind,
    cur: Option<OpId>,
}

impl Iterator for IntrusiveIter<'_> {
    type Item = OpId;
    fn next(&mut self) -> Option<OpId> {
        let cur = self.cur?;
        self.cur = self.arena[cur].neighbours(self.kind).1;
        Some(cur)
    }
}

/// The op arena alias (ADR 0001): a slotmap keyed by [`OpId`].
type OpArena = crate::kuna_checkedarena::Arena<OpId, PcodeOp>;

// ---------------------------------------------------------------------------
// PcodeOp
// ---------------------------------------------------------------------------

/// Common names and opcode flags come from the immutable instruction table.
fn shared_opcode(code: OpCode) -> &'static TypeOp {
    use std::sync::OnceLock;
    const COUNT: usize = OpCode::CPUI_MAX as usize + 1;
    static OPS: [OnceLock<TypeOp>; COUNT] = [const { OnceLock::new() }; COUNT];
    OPS[code as usize].get_or_init(|| crate::typeop::seam_type_op_for(code))
}

/// Lowest level operation of the p-code language (`op.hh:63-260`).
/// Group common rule inputs next to the live-id word following the record.
#[derive(Debug, Clone)]
#[repr(C)]
pub struct PcodeOp {
    links: IntrusiveLinks,
    details: Option<Box<OpDetails>>,
    start: SeqNum,
    parent: Option<crate::context::BlockId>,
    /// Absent slots stay null, including after shrinking or removing an input.
    first_inputs: [Option<VarnodeId>; 2],
    output: Option<VarnodeId>,
    input_count: int4,
    addlflags: uint4,
    flags: uint4,
    opcode: Option<OpCode>,
    /// (kuna rulecache) Monotonic structural version: bumped on every
    /// opcode/input/output mutation, used to validate op-read dependencies.
    struct_gen: u64,
}

impl PcodeOp {
    /// Construct a completely unattached PcodeOp (C++ `PcodeOp(int4,const
    /// SeqNum&)`, `op.cc:71`).  Space is reserved for `s` input slots, all
    /// initially `null`; output, opcode, and parent are null; flags start at 0
    /// (the op starts life dead).
    pub fn new(s: int4, sq: SeqNum) -> PcodeOp {
        PcodeOp {
            opcode: None,
            flags: 0,
            addlflags: 0,
            struct_gen: 0,
            start: sq,
            parent: None,
            links: IntrusiveLinks::default(),
            output: None,
            input_count: s.max(0),
            first_inputs: [None; 2],
            details: (s > 2).then(|| Box::new(OpDetails {
                extra_inputs: smallvec::smallvec![None; s as usize - 2],
                ..OpDetails::default()
            })),
        }
    }

    // --- Mutators used only by the bank / Funcdata (C++ private) ------------

    /// Set the opcode for this op, caching the op-code's property flags
    /// (C++ `PcodeOp::setOpcode`, `op.cc:299`).
    fn set_opcode(&mut self, t_op: TypeOp) {
        // Clear the flag bits that are derived from the opcode, then OR in the
        // new opcode's flags.
        self.flags &= !(pcodeop_flags::branch
            | pcodeop_flags::call
            | pcodeop_flags::coderef
            | pcodeop_flags::commutative
            | pcodeop_flags::returns
            | pcodeop_flags::nocollapse
            | pcodeop_flags::marker
            | pcodeop_flags::booloutput
            | pcodeop_flags::unary
            | pcodeop_flags::binary
            | pcodeop_flags::ternary
            | pcodeop_flags::special
            | pcodeop_flags::has_callspec
            | pcodeop_flags::return_copy);
        self.flags |= t_op.get_flags();
        let code = t_op.get_opcode();
        let shared = shared_opcode(code);
        self.opcode = Some(code);
        if t_op.flags == shared.flags
            && matches!((&t_op.name, &shared.name),
                (std::borrow::Cow::Borrowed(a), std::borrow::Cow::Borrowed(b)) if a == b)
        {
            if let Some(d) = &mut self.details {
                d.custom_opcode = None;
            }
        } else {
            self.details_mut().custom_opcode = Some(Box::new(t_op));
        }
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }

    /// Set the output Varnode (C++ `setOutput`).
    pub fn set_output(&mut self, vn: Option<VarnodeId>) {
        self.output = vn;
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }
    /// Clear a specific input Varnode to \e null (C++ `clearInput`).
    pub fn clear_input(&mut self, slot: int4) {
        self.set_input(None, slot);
    }
    /// Set a specific input Varnode (C++ `setInput`).
    pub fn set_input(&mut self, vn: Option<VarnodeId>, slot: int4) {
        let i = slot as usize;
        if i < 2 {
            assert!(slot < self.input_count);
            self.first_inputs[i] = vn;
        } else {
            self.tail_mut()[i - 2] = vn;
        }
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }

    /// (kuna rulecache) Structural version for dependency validation.
    pub(crate) fn struct_gen(&self) -> u64 {
        self.struct_gen
    }
    /// Set specific boolean attribute(s) (C++ `setFlag`).
    pub fn set_flag(&mut self, fl: uint4) {
        self.flags |= fl;
    }
    /// Clear specific boolean attribute(s) (C++ `clearFlag`).
    pub fn clear_flag(&mut self, fl: uint4) {
        self.flags &= !fl;
    }
    /// Set a specific additional boolean attribute (C++ `setAdditionalFlag`).
    pub fn set_additional_flag(&mut self, fl: uint4) {
        self.addlflags |= fl;
    }
    /// Clear a specific additional boolean attribute (C++ `clearAdditionalFlag`).
    pub fn clear_additional_flag(&mut self, fl: uint4) {
        self.addlflags &= !fl;
    }
    /// Flip the setting of specific boolean attribute(s) (C++ `flipFlag`).
    pub fn flip_flag(&mut self, fl: uint4) {
        self.flags ^= fl;
    }

    /// Make sure this op has exactly \b num inputs, all set to \e null
    /// (C++ `PcodeOp::setNumInputs`, `op.cc:313`).
    pub fn set_num_inputs(&mut self, num: int4) {
        self.input_count = num.max(0);
        self.first_inputs = [None; 2];
        if self.input_count > 2 || self.details.is_some() {
            let len = (self.input_count as usize).saturating_sub(2);
            let tail = self.tail_mut();
            tail.clear();
            tail.resize(len, None);
        }
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }

    /// Eliminate an input and close the gap (C++ `removeInput`, `op.cc:324`).
    pub fn remove_input(&mut self, slot: int4) {
        if self.input_count == 0 {
            return;
        }
        // As with the old shift-and-pop loop, a slot past the end pops the last.
        let i = (slot as usize).min(self.input_count as usize - 1);
        if i < 2 {
            if i == 0 {
                self.first_inputs[0] = self.first_inputs[1];
            }
            self.first_inputs[1] = if self.input_count <= 2 {
                None
            } else {
                self.tail_mut().remove(0)
            };
        } else {
            self.tail_mut().remove(i - 2);
        }
        self.input_count -= 1;
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }

    /// Insert a null slot before `slot` (C++ `insertInput`, `op.cc:334`).
    pub fn insert_input(&mut self, slot: int4) {
        let i = slot as usize;
        if i < 2 {
            assert!(slot <= self.input_count);
            if self.input_count >= 2 {
                let second = self.first_inputs[1];
                self.tail_mut().insert(0, second);
            }
            if i == 0 {
                self.first_inputs[1] = self.first_inputs[0];
            }
            self.first_inputs[i] = None;
        } else {
            assert!(self.input_count >= 2);
            self.tail_mut().insert(i - 2, None);
        }
        self.input_count += 1;
        self.struct_gen = self.struct_gen.wrapping_add(1);
    }

    /// Order this op within the ops for a single instruction (C++ `setOrder`).
    pub fn set_order(&mut self, ord: uintm) {
        self.start.set_order(ord);
    }
    /// Set the parent basic block of this op (C++ `setParent`).
    pub fn set_parent(&mut self, p: Option<crate::context::BlockId>) {
        self.parent = p;
    }

    // --- Public accessors (C++ inline getters) ------------------------------

    /// Get the number of inputs to this op (C++ `numInput`).
    pub fn num_input(&self) -> int4 {
        self.input_count
    }
    /// Get the output Varnode of this op or `None` (C++ `getOut`).
    pub fn get_out(&self) -> Option<VarnodeId> {
        self.output
    }
    /// Get a specific input Varnode to this op (C++ `getIn`).  The slot may hold
    /// `None` (a null input); an out-of-range slot is also `None` (matching the
    /// `Option` contract — callers that peek `getIn(1)` on an op before confirming
    /// it has two inputs, e.g. `RuleExpandLoad`, must not panic).
    pub fn get_in(&self, slot: int4) -> Option<VarnodeId> {
        let i = slot as usize;
        if i < 2 {
            self.first_inputs[i]
        } else {
            self.details.as_ref()?.extra_inputs.get(i - 2).copied().flatten()
        }
    }
    /// Get the parent basic block (C++ `getParent`).  STUB(W3-block).
    pub fn get_parent(&self) -> Option<crate::context::BlockId> {
        self.parent
    }
    /// Get the instruction address associated with this op (C++ `getAddr`).
    pub fn get_addr(&self) -> &Address {
        self.start.get_addr()
    }
    /// Get the time index indicating when this op was created (C++ `getTime`).
    pub fn get_time(&self) -> uintm {
        self.start.get_time()
    }
    /// Get the sequence number associated with this op (C++ `getSeqNum`).
    pub fn get_seq_num(&self) -> &SeqNum {
        &self.start
    }
    /// Get all boolean attributes (no direct C++ getter; mirrors `flags`).
    pub fn get_flags(&self) -> uint4 {
        self.flags
    }
    /// Get all additional boolean attributes (mirrors `addlflags`).
    pub fn get_addlflags(&self) -> uint4 {
        self.addlflags
    }

    /// \brief Get the slot number of the indicated input varnode (C++ `getSlot`).
    ///
    /// Returns the first slot equal to `vn`, or `numInput()` if absent (the C++
    /// returns the loop index `i==n` on no-match — note: *not* -1).
    pub fn get_slot(&self, vn: VarnodeId) -> int4 {
        if self.first_inputs[0] == Some(vn) {
            return 0;
        }
        if self.first_inputs[1] == Some(vn) {
            return 1;
        }
        if self.input_count <= 2 {
            return self.input_count;
        }
        let tail = &self.details.as_ref().expect("wide input tail").extra_inputs;
        tail.iter().position(|&v| v == Some(vn)).map_or(self.input_count, |i| i as int4 + 2)
    }

    /// Visit every matching MULTIEQUAL input in predecessor order.
    pub(crate) fn visit_input_slots(&self, vn: VarnodeId, mut visit: impl FnMut(int4)) {
        for i in 0..2 {
            if self.first_inputs[i] == Some(vn) {
                visit(i as int4);
            }
        }
        if self.input_count <= 2 {
            return;
        }
        let tail = &self.details.as_ref().expect("wide input tail").extra_inputs;
        for (i, &v) in tail.iter().enumerate() {
            if v == Some(vn) {
                visit(i as int4 + 2);
            }
        }
    }

    /// Get the evaluation type of this op (C++ `getEvalType`).
    pub fn get_eval_type(&self) -> uint4 {
        self.flags
            & (pcodeop_flags::unary
                | pcodeop_flags::binary
                | pcodeop_flags::special
                | pcodeop_flags::ternary)
    }

    /// Get type which indicates unusual halt in control-flow (C++ `getHaltType`).
    pub fn get_halt_type(&self) -> uint4 {
        self.flags
            & (pcodeop_flags::halt
                | pcodeop_flags::badinstruction
                | pcodeop_flags::unimplemented
                | pcodeop_flags::noreturn
                | pcodeop_flags::missing)
    }

    /// Return `true` if this op is dead (C++ `isDead`).
    pub fn is_dead(&self) -> bool {
        (self.flags & pcodeop_flags::dead) != 0
    }
    /// Return `true` if this op has an output (C++ `isAssignment`).
    pub fn is_assignment(&self) -> bool {
        self.output.is_some()
    }
    /// Return `true` if this op indicates call semantics (C++ `isCall`).
    pub fn is_call(&self) -> bool {
        (self.flags & pcodeop_flags::call) != 0
    }
    /// Return `true` if this acts as a call but has no full specification
    /// (C++ `isCallWithoutSpec`).
    pub fn is_call_without_spec(&self) -> bool {
        (self.flags & (pcodeop_flags::call | pcodeop_flags::has_callspec)) == pcodeop_flags::call
    }
    /// Return `true` if a special SSA form op (C++ `isMarker`).
    pub fn is_marker(&self) -> bool {
        (self.flags & pcodeop_flags::marker) != 0
    }
    /// Return `true` if op creates a varnode indirectly (C++ `isIndirectCreation`).
    pub fn is_indirect_creation(&self) -> bool {
        (self.flags & pcodeop_flags::indirect_creation) != 0
    }
    /// Return `true` if this INDIRECT is caused by STORE (C++ `isIndirectStore`).
    pub fn is_indirect_store(&self) -> bool {
        (self.flags & pcodeop_flags::indirect_store) != 0
    }
    /// Return `true` if this op is not directly represented in C output
    /// (C++ `notPrinted`).
    pub fn not_printed(&self) -> bool {
        (self.flags
            & (pcodeop_flags::marker | pcodeop_flags::nonprinting | pcodeop_flags::noreturn))
            != 0
    }
    /// Return `true` if this op produces a boolean output (C++ `isBoolOutput`).
    pub fn is_bool_output(&self) -> bool {
        (self.flags & pcodeop_flags::booloutput) != 0
    }
    /// Return `true` if this op is a branch (C++ `isBranch`).
    pub fn is_branch(&self) -> bool {
        (self.flags & pcodeop_flags::branch) != 0
    }
    /// Return `true` if this op is a call or branch (C++ `isCallOrBranch`).
    pub fn is_call_or_branch(&self) -> bool {
        (self.flags & (pcodeop_flags::branch | pcodeop_flags::call)) != 0
    }
    /// Return `true` if this op breaks fall-thru flow (C++ `isFlowBreak`).
    pub fn is_flow_break(&self) -> bool {
        (self.flags & (pcodeop_flags::branch | pcodeop_flags::returns)) != 0
    }
    /// Return `true` if this op flips the true/false meaning of its branching
    /// (C++ `isBooleanFlip`).
    pub fn is_boolean_flip(&self) -> bool {
        (self.flags & pcodeop_flags::boolean_flip) != 0
    }
    /// Return `true` if the fall-thru branch is taken when the boolean input is
    /// true (C++ `isFallthruTrue`).
    pub fn is_fallthru_true(&self) -> bool {
        (self.flags & pcodeop_flags::fallthru_true) != 0
    }
    /// Return `true` if the first input is a code reference (C++ `isCodeRef`).
    pub fn is_code_ref(&self) -> bool {
        (self.flags & pcodeop_flags::coderef) != 0
    }
    /// Return `true` if this starts an instruction (C++ `isInstructionStart`).
    pub fn is_instruction_start(&self) -> bool {
        (self.flags & pcodeop_flags::startmark) != 0
    }
    /// Return `true` if this starts a basic block (C++ `isBlockStart`).
    pub fn is_block_start(&self) -> bool {
        (self.flags & pcodeop_flags::startbasic) != 0
    }
    /// Return `true` if modified by the current action (C++ `isModified`).
    pub fn is_modified(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::modified) != 0
    }
    /// Return `true` if this op has been marked (C++ `isMark`).
    pub fn is_mark(&self) -> bool {
        (self.flags & pcodeop_flags::mark) != 0
    }
    /// Set the mark on this op (C++ `setMark`).
    pub fn set_mark(&mut self) {
        self.flags |= pcodeop_flags::mark;
    }
    /// Return `true` if a warning has been generated for this op (C++ `isWarning`).
    pub fn is_warning(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::warning) != 0
    }
    /// Clear any mark on this op (C++ `clearMark`).
    pub fn clear_mark(&mut self) {
        self.flags &= !pcodeop_flags::mark;
    }
    /// Return `true` if this causes an INDIRECT (C++ `isIndirectSource`).
    pub fn is_indirect_source(&self) -> bool {
        (self.flags & pcodeop_flags::indirect_source) != 0
    }
    /// Mark this op as source of INDIRECT (C++ `setIndirectSource`).
    pub fn set_indirect_source(&mut self) {
        self.flags |= pcodeop_flags::indirect_source;
    }
    /// Clear INDIRECT source flag (C++ `clearIndirectSource`).
    pub fn clear_indirect_source(&mut self) {
        self.flags &= !pcodeop_flags::indirect_source;
    }
    /// Return `true` if this produces/consumes ptrs (C++ `isPtrFlow`).
    pub fn is_ptr_flow(&self) -> bool {
        (self.flags & pcodeop_flags::ptrflow) != 0
    }
    /// Mark this op as consuming/producing ptrs (C++ `setPtrFlow`).
    pub fn set_ptr_flow(&mut self) {
        self.flags |= pcodeop_flags::ptrflow;
    }
    /// Return `true` if this does datatype propagation (C++ `doesSpecialPropagation`).
    pub fn does_special_propagation(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::special_prop) != 0
    }
    /// Return `true` if this needs special printing (C++ `doesSpecialPrinting`).
    pub fn does_special_printing(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::special_print) != 0
    }
    /// Return `true` if this COPY is \e incidental (C++ `isIncidentalCopy`).
    pub fn is_incidental_copy(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::incidental_copy) != 0
    }
    /// Return `true` if output is 1-bit boolean (C++ `isCalculatedBool`).
    pub fn is_calculated_bool(&self) -> bool {
        (self.flags & (pcodeop_flags::calculated_bool | pcodeop_flags::booloutput)) != 0
    }
    /// Return `true` if we have already examined this cpool (C++ `isCpoolTransformed`).
    pub fn is_cpool_transformed(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::is_cpool_transformed) != 0
    }
    /// Is data-type propagation from below stopped (C++ `stopsTypePropagation`).
    pub fn stops_type_propagation(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::stop_type_propagation) != 0
    }
    /// Stop data-type propagation from below (C++ `setStopTypePropagation`).
    pub fn set_stop_type_propagation(&mut self) {
        self.addlflags |= pcodeop_addlflags::stop_type_propagation;
    }
    /// Allow data-type propagation from below (C++ `clearStopTypePropagation`).
    pub fn clear_stop_type_propagation(&mut self) {
        self.addlflags &= !pcodeop_addlflags::stop_type_propagation;
    }
    /// (kuna) Was this comparison canonicalized from a LESSEQUAL
    /// (C++ `isCanonicalLessequal`).
    pub fn is_canonical_lessequal(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::canonical_lessequal) != 0
    }
    /// (kuna) Mark this comparison as canonicalized from a LESSEQUAL
    /// (C++ `setCanonicalLessequal`).
    pub fn set_canonical_lessequal(&mut self) {
        self.addlflags |= pcodeop_addlflags::canonical_lessequal;
    }
    /// (kuna) Clear the canonicalized-LESSEQUAL mark (C++ `clearCanonicalLessequal`).
    pub fn clear_canonical_lessequal(&mut self) {
        self.addlflags &= !pcodeop_addlflags::canonical_lessequal;
    }
    /// If `true`, do not remove output as dead code (C++ `holdOutput`).
    pub fn hold_output(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::hold_output) != 0
    }
    /// Prevent output from being removed as dead code (C++ `setHoldOutput`).
    pub fn set_hold_output(&mut self) {
        self.addlflags |= pcodeop_addlflags::hold_output;
    }
    /// Output is root of CONCAT tree (C++ `isPartialRoot`).
    pub fn is_partial_root(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::concat_root) != 0
    }
    /// Mark this as root of CONCAT tree (C++ `setPartialRoot`).
    pub fn set_partial_root(&mut self) {
        self.addlflags |= pcodeop_addlflags::concat_root;
    }
    /// Is this a \e return form COPY (C++ `isReturnCopy`).
    pub fn is_return_copy(&self) -> bool {
        (self.flags & pcodeop_flags::return_copy) != 0
    }
    /// Check if INDIRECT collapse is possible (C++ `noIndirectCollapse`).
    pub fn no_indirect_collapse(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::no_indirect_collapse) != 0
    }
    /// Prevent collapse of INDIRECT (C++ `setNoIndirectCollapse`).
    pub fn set_no_indirect_collapse(&mut self) {
        self.addlflags |= pcodeop_addlflags::no_indirect_collapse;
    }
    /// Is STORE location supposed to be unmapped (C++ `isStoreUnmapped`).
    pub fn is_store_unmapped(&self) -> bool {
        (self.addlflags & pcodeop_addlflags::store_unmapped) != 0
    }
    /// Mark that STORE location should be unmapped (C++ `setStoreUnmapped`).
    pub fn set_store_unmapped(&mut self) {
        self.addlflags |= pcodeop_addlflags::store_unmapped;
    }
    /// Return `true` if this LOADs or STOREs from a dynamic spacebase pointer
    /// (C++ `usesSpacebasePtr`).
    pub fn uses_spacebase_ptr(&self) -> bool {
        (self.flags & pcodeop_flags::spacebase_ptr) != 0
    }
    /// Return `true` if inputs commute (C++ `isCommutative`).
    pub fn is_commutative(&self) -> bool {
        (self.flags & pcodeop_flags::commutative) != 0
    }

    /// Get the behavioral class for this op, or `None` (C++ `getOpcode`).
    pub fn get_opcode(&self) -> Option<&TypeOp> {
        let code = self.opcode?;
        let custom = self.details.as_ref().and_then(|d| d.custom_opcode.as_deref());
        Some(custom.unwrap_or_else(|| shared_opcode(code)))
    }

    /// Get the op-code id (enum) for this op (C++ `code` = `opcode->getOpcode()`).
    ///
    /// Panics if the opcode is unset (the C++ would dereference a null `opcode`
    /// — an internal-invariant violation, ADR 0004): `code()` is only ever
    /// called on ops that have been through `PcodeOpBank::change_opcode`.
    #[inline]
    pub fn code(&self) -> OpCode {
        self.opcode.expect("PcodeOp::code() on op with no opcode set (C++ UB)")
    }

    /// Return the display name of this op's op-code (C++ `getOpName` =
    /// `opcode->getName()`).  Panics if the opcode is unset (C++ UB).
    pub fn get_op_name(&self) -> &str {
        self.get_opcode()
            .expect("PcodeOp::getOpName() on op with no opcode set (C++ UB)")
            .get_name()
    }

    /// Get the (prev, next) neighbours in the parent basic-block list
    /// (the dereferenced C++ `basiciter`).
    ///
    /// STUB(W3-block): a [`BlockBasic`](crate::context::BlockId) keeps its own
    /// `std::list<PcodeOp *>` (`op`/`deadlist` in `block.hh`) and caches each
    /// op's position as `basiciter`.  That per-block list head/tail belongs to
    /// the `block`/`funcdata_block` wave; the *membership links* live here on
    /// the op (the third of the three intrusive memberships, ADR 0001).  The
    /// block wave reads these via `basic_neighbours` and rewires them via
    /// [`set_basic_prev`](PcodeOp::set_basic_prev)/[`set_basic_next`](PcodeOp::set_basic_next)
    /// exactly as the C++ stores/updates `basiciter`.
    ///
    /// STUB(W3-block): only the not-yet-ported block wave (and the in-module
    /// test) consume these, so they are unused in the op crate alone.
    #[allow(dead_code)]
    pub(crate) fn basic_neighbours(&self) -> (Option<OpId>, Option<OpId>) {
        self.neighbours(ListKind::Basic)
    }
    /// Set the predecessor link in the parent basic-block list (STUB(W3-block)).
    #[allow(dead_code)]
    pub(crate) fn set_basic_prev(&mut self, v: Option<OpId>) {
        self.set_prev(ListKind::Basic, v);
    }
    /// Set the successor link in the parent basic-block list (STUB(W3-block)).
    #[allow(dead_code)]
    pub(crate) fn set_basic_next(&mut self, v: Option<OpId>) {
        self.set_next(ListKind::Basic, v);
    }

    /// \brief Find the slot for a Varnode that may occupy multiple input slots
    /// (C++ `PcodeOp::getRepeatSlot`, `op.cc:93`).
    ///
    /// `descend_prefix` is the prefix of `vn`'s descend list up to (exclusive
    /// of) the specific descendant iterator producing `this`; the C++ walks
    /// `vn->beginDescend()` up to `iter` counting hits of `this`.  Returns the
    /// slot, or `-1` if not found (the C++ sentinel).
    ///
    /// STUB(W3): the C++ takes a live `vn->beginDescend()..iter` range; the
    /// Funcdata-mediated caller (`funcdata_op`) supplies that prefix as a slice
    /// of `OpId`s read from the varnode bank.
    pub fn get_repeat_slot(
        &self,
        vn: VarnodeId,
        first_slot: int4,
        descend_prefix: &[OpId],
        self_id: OpId,
    ) -> int4 {
        // count = 1 + (#occurrences of `this` in the prefix [begin, iter))
        let mut count = 1;
        for &oiter in descend_prefix {
            if oiter == self_id {
                count += 1;
            }
        }
        if count == 1 {
            return first_slot;
        }
        let mut recount = 1;
        let mut i = first_slot + 1;
        while (i as usize) < self.input_count as usize {
            if self.get_in(i) == Some(vn) {
                recount += 1;
                if recount == count {
                    return i;
                }
            }
            i += 1;
        }
        -1
    }

    /// Print raw info about this op to a string (C++ `printRaw`,
    /// `opcode->printRaw(s,this)`).
    ///
    /// STUB(W6): TypeOp printing depends on the W6 `TypeOp` print dispatch and
    /// per-op formatting; until W6 supplies it this returns the boundary-deferred
    /// error rather than guessing a rendering.
    pub fn print_raw(&self, _s: &mut String) -> kuna_base::error::KunaResult<()> {
        Err(kuna_base::error::KunaError::lowlevel(
            "kuna rust port: PcodeOp::printRaw requires TypeOp printing (W6)",
        ))
    }
}

// ---------------------------------------------------------------------------
// Varnode-mediated PcodeOp helpers (ADR 0001: Funcdata-mediated access)
// ---------------------------------------------------------------------------
//
// These C++ `PcodeOp` methods read input/output *Varnode* contents.  Under
// ADR 0001 that access funnels through the owning store; here it is the
// `VarnodeBank` (the not-yet-ported `Funcdata` will route through the same
// bank).  Each is a free function taking `&PcodeOp` + `&VarnodeBank`, exactly
// mirroring the C++ member body.

/// Can this op be collapsed to a COPY of a constant? (C++ `PcodeOp::isCollapsible`,
/// `op.cc:115`).  All inputs must be constants and the op must be an assignment.
pub fn is_collapsible(op: &PcodeOp, vbank: &VarnodeBank) -> bool {
    if (op.flags & pcodeop_flags::nocollapse) != 0 {
        return false;
    }
    if !op.is_assignment() {
        return false;
    }
    if op.num_input() == 0 {
        return false;
    }
    for i in 0..op.num_input() as usize {
        let vn = vbank
            .get(op.get_in(i as int4).expect("isCollapsible: null input (C++ UB)"))
            .expect("isCollapsible: stale input id");
        if !vn.is_constant() {
            return false;
        }
    }
    let out = vbank
        .get(op.output.expect("isCollapsible: null output (C++ UB)"))
        .expect("isCollapsible: stale output id");
    // int4 size, sizeof(uintb) == 8
    if out.get_size() as i64 as u64 > 8 {
        return false;
    }
    true
}

/// Produce a CSE hash of the op (C++ `PcodeOp::getCseHash`, `op.cc:153`).
/// Returns 0 if the op is not cse-hashable.
pub fn get_cse_hash(op: &PcodeOp, vbank: &VarnodeBank) -> uintm {
    if (op.get_eval_type() & (pcodeop_flags::unary | pcodeop_flags::binary)) == 0 {
        return 0;
    }
    if op.code() == OpCode::CPUI_COPY {
        return 0;
    }
    let out = vbank
        .get(op.output.expect("getCseHash: null output (C++ UB)"))
        .expect("getCseHash: stale output id");
    let mut hash: uintm = ((out.get_size() as uintm) << 8) | (op.code() as i32 as uintm);
    for i in 0..op.num_input() as usize {
        let vn = vbank
            .get(op.get_in(i as int4).expect("getCseHash: null input (C++ UB)"))
            .expect("getCseHash: stale input id");
        // rotate-left by 8
        hash = (hash << 8) | (hash >> (std::mem::size_of::<uintm>() * 8 - 8));
        if vn.is_constant() {
            hash ^= vn.get_offset() as uintm;
        } else {
            hash ^= vn.get_create_index(); // uintm == uint4
        }
    }
    hash
}

/// Do two ops represent a common subexpression? (C++ `PcodeOp::isCseMatch`,
/// `op.cc:176`).  Full test corresponding to [`get_cse_hash`].
pub fn is_cse_match(op: &PcodeOp, other: &PcodeOp, vbank: &VarnodeBank) -> bool {
    if (op.get_eval_type() & (pcodeop_flags::unary | pcodeop_flags::binary)) == 0 {
        return false;
    }
    if (other.get_eval_type() & (pcodeop_flags::unary | pcodeop_flags::binary)) == 0 {
        return false;
    }
    let out1 = vbank
        .get(op.output.expect("isCseMatch: null output (C++ UB)"))
        .expect("isCseMatch: stale output id");
    let out2 = vbank
        .get(other.output.expect("isCseMatch: null output (C++ UB)"))
        .expect("isCseMatch: stale output id");
    if out1.get_size() != out2.get_size() {
        return false;
    }
    if op.code() != other.code() {
        return false;
    }
    if op.code() == OpCode::CPUI_COPY {
        return false;
    }
    if op.num_input() != other.num_input() {
        return false;
    }
    for i in 0..op.num_input() as usize {
        let id1 = op.get_in(i as int4);
        let id2 = other.get_in(i as int4);
        if id1 == id2 {
            continue;
        }
        let vn1 = vbank.get(id1.expect("isCseMatch: null input (C++ UB)")).expect("stale id");
        let vn2 = vbank.get(id2.expect("isCseMatch: null input (C++ UB)")).expect("stale id");
        if vn1.is_constant() && vn2.is_constant() && (vn1.get_offset() == vn2.get_offset()) {
            continue;
        }
        return false;
    }
    true
}

/// Compute the local non-zero mask for the op's output (C++
/// `PcodeOp::getNZMaskLocal`, `op.cc:571`).  Assumes the op has an output.
///
/// `cliploop` skips inputs on known looping edges (MULTIEQUAL); the loop-edge
/// test (`parent->isLoopIn(i)`) needs the block graph, so the caller passes a
/// closure `is_loop_in(slot) -> bool` for it (STUB(W3-block); for non-MULTIEQUAL
/// ops it is never consulted).
pub fn get_nz_mask_local(
    op: &PcodeOp,
    vbank: &VarnodeBank,
    cliploop: bool,
    is_loop_in: &dyn Fn(int4) -> bool,
) -> uintb {
    // Local helpers reading the i-th input varnode through the bank.
    let in_vn = |i: int4| {
        vbank
            .get(op.get_in(i).expect("getNZMaskLocal: null input (C++ UB)"))
            .expect("getNZMaskLocal: stale input id")
    };
    let in_nz = |i: int4| -> uintb { in_vn(i).get_nz_mask() };
    let in_size = |i: int4| -> int4 { in_vn(i).get_size() };
    let in_is_const = |i: int4| -> bool { in_vn(i).is_constant() };
    let in_offset = |i: int4| -> uintb { in_vn(i).get_offset() };

    let size = vbank
        .get(op.output.expect("getNZMaskLocal: null output (C++ UB)"))
        .expect("getNZMaskLocal: stale output id")
        .get_size();
    let fullmask = calc_mask(size);
    let usize_uintb: i32 = std::mem::size_of::<uintb>() as i32; // sizeof(uintb)==8

    let resmask: uintb = match op.code() {
        OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL
        | OpCode::CPUI_INT_SLESS
        | OpCode::CPUI_INT_SLESSEQUAL
        | OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_LESSEQUAL
        | OpCode::CPUI_INT_CARRY
        | OpCode::CPUI_INT_SCARRY
        | OpCode::CPUI_INT_SBORROW
        | OpCode::CPUI_BOOL_NEGATE
        | OpCode::CPUI_BOOL_XOR
        | OpCode::CPUI_BOOL_AND
        | OpCode::CPUI_BOOL_OR
        | OpCode::CPUI_FLOAT_EQUAL
        | OpCode::CPUI_FLOAT_NOTEQUAL
        | OpCode::CPUI_FLOAT_LESS
        | OpCode::CPUI_FLOAT_LESSEQUAL
        | OpCode::CPUI_FLOAT_NAN => 1, // Only 1 bit not guaranteed to be 0
        OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => in_nz(0),
        OpCode::CPUI_INT_SEXT => sign_extend_sized(in_nz(0), in_size(0), size),
        OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_OR => {
            let mut resmask = in_nz(0);
            if resmask != fullmask {
                resmask |= in_nz(1);
            }
            resmask
        }
        OpCode::CPUI_INT_AND => {
            let mut resmask = in_nz(0);
            if resmask != 0 {
                resmask &= in_nz(1);
            }
            resmask
        }
        OpCode::CPUI_INT_LEFT => {
            if !in_is_const(1) {
                fullmask
            } else {
                let sa = in_offset(1) as int4; // Get shift amount
                let resmask = in_nz(0);
                pcode_left(resmask, sa) & fullmask
            }
        }
        OpCode::CPUI_INT_RIGHT => {
            if !in_is_const(1) {
                fullmask
            } else {
                let sz1 = in_size(0);
                let sa = in_offset(1) as int4; // Get shift amount
                let mut resmask = pcode_right(in_nz(0), sa);
                if sz1 > usize_uintb {
                    // resmask did not hold most sig bits of mask
                    if sa >= 8 * sz1 {
                        resmask = 0;
                    } else if sa >= 8 * usize_uintb {
                        // Full mask shifted over 8*sizeof(uintb)
                        resmask = calc_mask(sz1 - usize_uintb);
                        // C++ `resmask >>= (sa-8*sizeof(uintb))` relies on x86
                        // shift-count masking; sa can exceed 64 for >16-byte inputs.
                        resmask = resmask.wshr((sa - 8 * usize_uintb) as u32);
                    } else {
                        // Fill in one bits from part of mask not originally calculated
                        let mut tmp: uintb = 0;
                        tmp = tmp.wsub(1);
                        tmp = tmp.wshl((8 * usize_uintb - sa) as u32);
                        resmask |= tmp;
                    }
                }
                resmask
            }
        }
        OpCode::CPUI_INT_SRIGHT => {
            if (!in_is_const(1)) || (size > usize_uintb) {
                fullmask
            } else {
                let sa = in_offset(1) as int4; // Get shift amount
                let mut resmask = in_nz(0);
                if (resmask & (fullmask ^ (fullmask >> 1))) == 0 {
                    // If we know sign bit is zero
                    resmask = pcode_right(resmask, sa); // Same as CPUI_INT_RIGHT
                } else {
                    resmask = pcode_right(resmask, sa);
                    // C++ `(fullmask >> sa)` relies on x86 shift-count masking;
                    // a constant-folded sa can be >= 64 for a <=8-byte input.
                    resmask |= fullmask.wshr(sa as u32) ^ fullmask; // Don't know new high bits
                }
                resmask
            }
        }
        OpCode::CPUI_INT_DIV => {
            let val = in_nz(0);
            let mut resmask = coveringmask(val);
            if in_is_const(1) {
                // Dividing by power of 2 is equiv to right shift
                let sa = mostsigbit_set(in_nz(1));
                if sa != -1 {
                    resmask >>= sa; // Add sa additional zerobits
                }
            }
            resmask
        }
        OpCode::CPUI_INT_REM => {
            let val = in_nz(1).wsub(1); // Result is less than modulus
            coveringmask(val)
        }
        OpCode::CPUI_POPCOUNT => {
            let sz1 = popcount(in_nz(0));
            let mut resmask = coveringmask(sz1 as i64 as uintb); // (uintb)sz1
            resmask &= fullmask;
            resmask
        }
        OpCode::CPUI_LZCOUNT => {
            let mut resmask = coveringmask((in_size(0) * 8) as i64 as uintb);
            resmask &= fullmask;
            resmask
        }
        OpCode::CPUI_SUBPIECE => {
            let mut resmask = in_nz(0);
            let sz1 = in_offset(1) as int4;
            let in_word = (sz1 as u32) < usize_uintb as u32;
            if in_size(0) <= usize_uintb {
                if in_word {
                    resmask >>= 8 * sz1;
                } else {
                    resmask = 0;
                }
            } else {
                // Extended precision
                if in_word {
                    resmask >>= 8 * sz1;
                    if sz1 > 0 {
                        resmask |= fullmask << (8 * (usize_uintb - sz1));
                    }
                } else {
                    resmask = fullmask;
                }
            }
            resmask &= fullmask;
            resmask
        }
        OpCode::CPUI_PIECE => {
            let sa = in_size(1);
            let mut resmask = in_nz(0);
            resmask = if sa < usize_uintb { resmask << (8 * sa) } else { 0 };
            resmask |= in_nz(1);
            resmask
        }
        OpCode::CPUI_INT_MULT => {
            let val = in_nz(0);
            let mut resmask = in_nz(1);
            if size > usize_uintb {
                resmask = fullmask;
            } else {
                let sz1 = mostsigbit_set(val);
                let sz2 = mostsigbit_set(resmask);
                if sz1 == -1 || sz2 == -1 {
                    resmask = 0;
                } else {
                    let l1 = leastsigbit_set(val);
                    let l2 = leastsigbit_set(resmask);
                    let sa = l1 + l2;
                    if sa >= 8 * size {
                        resmask = 0;
                    } else {
                        let sz1b = sz1 - l1 + 1;
                        let sz2b = sz2 - l2 + 1;
                        let mut total = sz1b + sz2b;
                        if sz1b == 1 || sz2b == 1 {
                            total -= 1;
                        }
                        resmask = fullmask;
                        if total < 8 * size {
                            resmask >>= 8 * size - total;
                        }
                        resmask = resmask.wshl(sa as u32) & fullmask;
                    }
                }
            }
            resmask
        }
        OpCode::CPUI_INT_ADD => {
            let mut resmask = in_nz(0);
            if resmask != fullmask {
                let othermask = in_nz(1);
                if (othermask & resmask) == 0 {
                    resmask |= othermask;
                } else {
                    resmask |= othermask;
                    resmask |= resmask << 1; // Account for possible carries
                }
                resmask &= fullmask;
            }
            resmask
        }
        OpCode::CPUI_MULTIEQUAL => {
            if op.num_input() == 0 {
                fullmask
            } else {
                let mut resmask: uintb = 0;
                if cliploop {
                    for i in 0..op.num_input() as usize {
                        if is_loop_in(i as int4) {
                            continue;
                        }
                        resmask |= in_nz(i as int4);
                    }
                } else {
                    for i in 0..op.num_input() as usize {
                        resmask |= in_nz(i as int4);
                    }
                }
                resmask
            }
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CPOOLREF => {
            if op.is_calculated_bool() {
                1 // In certain cases we know the output is strictly boolean
            } else {
                fullmask
            }
        }
        _ => fullmask,
    };
    resmask
}

// ---------------------------------------------------------------------------
// IopSpace::printRaw — restored under LOSS-012 (op.cc:41-59)
// ---------------------------------------------------------------------------

/// Print info about the op an \b iop-space address refers to
/// (C++ `IopSpace::printRaw`, `op.cc:41-59`), restored from LOSS-012.
///
/// The `offset` of an iop-space address encodes a `PcodeOp *`.  In the arena
/// model that is an [`OpId`]; the kuna-base `IopSpace::printRaw` arm decodes the
/// offset to an id and routes here once the op arena is reachable.  Beyond
/// PcodeOp identity (`getSeqNum`/`isBranch`) the branch arm needs the block
/// graph (`getParent`, `bs->sizeOut`, `bs->getOut`, `bl->getStart`), supplied
/// by `block_info` (STUB(W3-block)).
///
/// `op` is the op the address refers to; `block_info`, when the op is a branch,
/// yields the `(shortcut_char, target_start_addr)` of the branch target's start
/// block — exactly the `code_<shortcut><addr>` the C++ prints.
pub fn iop_space_print_raw(
    op: &PcodeOp,
    s: &mut String,
    block_info: &dyn Fn(&PcodeOp) -> (char, Address),
) -> kuna_base::error::KunaResult<()> {
    if !op.is_branch() {
        // op parameter for CPUI_INDIRECT
        return op.get_seq_num().print_raw(s);
    }
    // choose non-fallthru target; print code_<shortcut><addr>
    let (shortcut, target_start) = block_info(op);
    s.push_str("code_");
    s.push(shortcut);
    target_start.print_raw(s)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// PieceNode — a node in a tree of CPUI_PIECE operations (op.hh:269, op.cc:822)
// ---------------------------------------------------------------------------

/// \brief A node in a tree structure of CPUI_PIECE operations.
///
/// Port of the C++ `class PieceNode` (`op.hh:269-284`).  When a group of
/// Varnodes are concatenated into a larger structure, this object gathers the
/// PcodeOps (and Varnodes) in the data-flow and views them as a unit.  The
/// `pieceOp` holds the [`OpId`] (C++ stores the `PcodeOp *`); the input Varnode
/// is `pieceOp->getIn(slot)`.
#[derive(Debug, Clone, Copy)]
pub struct PieceNode {
    /// CPUI_PIECE operation combining this particular Varnode piece.
    piece_op: OpId,
    /// The particular slot of this Varnode within CPUI_PIECE.
    slot: int4,
    /// Byte offset into structure/array.
    type_offset: int4,
    /// `true` if this is a leaf of the tree structure.
    leaf: bool,
}

impl PieceNode {
    pub fn new(op: OpId, sl: int4, off: int4, l: bool) -> PieceNode {
        PieceNode { piece_op: op, slot: sl, type_offset: off, leaf: l }
    }
    /// Return `true` if this node is a leaf of the tree structure (C++ `isLeaf`).
    pub fn is_leaf(&self) -> bool {
        self.leaf
    }
    /// Get the byte offset of this node into the data-type (C++ `getTypeOffset`).
    pub fn get_type_offset(&self) -> int4 {
        self.type_offset
    }
    /// Get the input slot associated with this node (C++ `getSlot`).
    pub fn get_slot(&self) -> int4 {
        self.slot
    }
    /// Get the PcodeOp reading this piece (C++ `getOp`).
    pub fn get_op(&self) -> OpId {
        self.piece_op
    }
    /// Get the Varnode representing this piece (C++ `getVarnode`).
    pub fn get_varnode(&self, obank: &PcodeOpBank) -> VarnodeId {
        obank
            .get(self.piece_op)
            .expect("PieceNode: stale op")
            .get_in(self.slot)
            .expect("PieceNode: null PIECE input")
    }
}

/// `vn->loneDescend()` at the bank level (C++ `Varnode::loneDescend`).
fn bank_lone_descend(obank: &PcodeOpBank, vbank: &VarnodeBank, vn: VarnodeId) -> Option<OpId> {
    let v = vbank.get(vn)?;
    if v.num_descend() != 1 {
        return None;
    }
    let op = v.descend_iter().next()?;
    // C++ loneDescend skips ops whose output is the same as the read (it does
    // not — loneDescend just returns the single descendant); kept faithful.
    let _ = obank;
    Some(op)
}

/// Determine if a Varnode is a leaf within the CONCAT tree rooted at `root_vn`
/// (C++ `PieceNode::isLeaf`, `op.cc:831`).
///
/// `rootVn->getSymbolEntry() != vn->getSymbolEntry()` (the mapped-symbol arm) is
/// a W4 boundary: the merged Varnode carries no `mapentry` link, so a *mapped*
/// Varnode is treated as a leaf (the conservative C++ result when the two symbol
/// entries differ).  An unmapped Varnode never hits this arm. // STUB(W4)
pub fn piece_is_leaf(
    obank: &PcodeOpBank,
    vbank: &VarnodeBank,
    root_vn: VarnodeId,
    vn: VarnodeId,
    rel_offset: int4,
) -> bool {
    piece_is_leaf_inner(obank, vbank, root_vn, vn, rel_offset, None)
}

/// Container-entry-aware identity for a Varnode (kuna analog of
/// `Varnode::getSymbolEntry()`); see [`piece_is_leaf_inner`].
pub type SymbolEntryKey = (crate::database::SymbolId, uintb, int4);

/// Core of [`piece_is_leaf`] with an optional Symbol-entry resolver.
///
/// When `entry_of` is supplied, the mapped arm faithfully transcribes C++
/// `if (vn->isMapped() && rootVn->getSymbolEntry() != vn->getSymbolEntry())
/// return true;` — a mapped Varnode is a leaf only when it resolves to a
/// *different* containing SymbolEntry than the root.  When `entry_of` is `None`
/// (the proto-partial-tree path that has no scope handle), the conservative W4
/// stub is preserved: any mapped non-root Varnode is a leaf.
pub fn piece_is_leaf_inner(
    obank: &PcodeOpBank,
    vbank: &VarnodeBank,
    root_vn: VarnodeId,
    vn: VarnodeId,
    rel_offset: int4,
    entry_of: Option<&dyn Fn(VarnodeId) -> Option<SymbolEntryKey>>,
) -> bool {
    let v = vbank.get(vn).expect("piece_is_leaf: stale vn");
    if v.is_mapped() {
        match entry_of {
            Some(resolve) => {
                // C++ compares SymbolEntry pointers: leaf iff the entries differ.
                if resolve(vn) != resolve(root_vn) {
                    return true;
                }
                // Same containing entry as the root -> fall through (not a leaf
                // on this account); the structural tests below still apply.
            }
            None => {
                // STUB(W4): without a resolver we cannot compare entries; a mapped
                // non-root Varnode is conservatively a leaf.
                return true;
            }
        }
    }
    if !v.is_written() {
        return true;
    }
    let def = match v.get_def() {
        Some(d) => d,
        None => return true,
    };
    if obank.get(def).expect("piece_is_leaf: stale def").code() != OpCode::CPUI_PIECE {
        return true;
    }
    if bank_lone_descend(obank, vbank, vn).is_none() {
        return true;
    }
    if v.is_addr_tied() {
        let root_addr = vbank.get(root_vn).expect("piece_is_leaf: stale root").get_addr().clone();
        let addr = &root_addr + rel_offset as i64;
        if v.get_addr() != &addr {
            return true;
        }
    }
    false
}

/// Build the CONCAT tree rooted at `root_vn` (C++ `PieceNode::gatherPieces`,
/// `op.cc:895`).  Recursively walks backward through CPUI_PIECE ops, stopping at
/// leaves, recording each node's leaf-ness and offset within the root data-type.
pub fn gather_pieces(
    stack: &mut Vec<PieceNode>,
    obank: &PcodeOpBank,
    vbank: &VarnodeBank,
    root_vn: VarnodeId,
    op: OpId,
    base_offset: int4,
    root_offset: int4,
) {
    gather_pieces_inner(stack, obank, vbank, root_vn, op, base_offset, root_offset, None)
}

/// [`gather_pieces`] with an optional Symbol-entry resolver threaded to
/// [`piece_is_leaf_inner`] (C++ `RulePieceStructure` supplies the real
/// `getSymbolEntry()` comparison; the proto-partial-tree caller passes `None`).
#[allow(clippy::too_many_arguments)]
pub fn gather_pieces_inner(
    stack: &mut Vec<PieceNode>,
    obank: &PcodeOpBank,
    vbank: &VarnodeBank,
    root_vn: VarnodeId,
    op: OpId,
    base_offset: int4,
    root_offset: int4,
    entry_of: Option<&dyn Fn(VarnodeId) -> Option<SymbolEntryKey>>,
) {
    let root_big_endian = vbank
        .get(root_vn)
        .expect("gather_pieces: stale root")
        .get_addr()
        .get_space()
        .map(|s| s.is_big_endian())
        .unwrap_or(false);
    for i in 0..2 {
        let opref = obank.get(op).expect("gather_pieces: stale op");
        let vn = opref.get_in(i).expect("gather_pieces: null PIECE input");
        let offset = if root_big_endian == (i == 1) {
            let other = opref.get_in(1 - i).expect("gather_pieces: null PIECE input");
            base_offset + vbank.get(other).expect("gather_pieces: stale other").get_size()
        } else {
            base_offset
        };
        let res = piece_is_leaf_inner(obank, vbank, root_vn, vn, offset - root_offset, entry_of);
        stack.push(PieceNode::new(op, i, offset, res));
        if !res {
            let def = vbank.get(vn).expect("gather_pieces: stale vn").get_def().expect("gather_pieces: non-leaf vn has no def");
            gather_pieces_inner(stack, obank, vbank, root_vn, def, offset, root_offset, entry_of);
        }
    }
}

// ---------------------------------------------------------------------------
// PcodeOpBank — container of all PcodeOps for a function
// ---------------------------------------------------------------------------

/// \brief Container class for PcodeOps associated with a single function
///
/// Port of the C++ `class PcodeOpBank` (`op.hh:296-359`).  The op arena lives
/// here (ADR 0001) with a sequence index and six [`IntrusiveList`]s sharing
/// the per-op links.  The
/// `deadandgone` retired list keeps ids alive (the C++ keeps the heap objects
/// until container teardown so dangling pointers stay valid); here the arena
/// keeps the slot until [`clear`](PcodeOpBank::clear).
pub struct PcodeOpBank {
    /// Shared with the Varnode bank while a low-bit proof is valid.
    pub(crate) low_bit_input: Option<std::rc::Rc<VarnodeId>>,
    /// The op arena: the bank owns the store (ADR 0001)
    arena: OpArena,
    /// The main sequence-number sort (C++ `PcodeOpTree optree`)
    optree: OpIndex,
    /// (kuna) Bumped by every [`Self::optree`] insertion and removal, so a
    /// holder of a cached run of successors can tell in O(1) whether the tree
    /// still orders the way it did — see [`Self::optree_epoch`].
    optree_epoch: u64,
    /// List of \e dead PcodeOps (C++ `deadlist`)
    deadlist: IntrusiveList,
    /// List of \e alive PcodeOps (C++ `alivelist`)
    alivelist: IntrusiveList,
    /// List of STORE PcodeOps (C++ `storelist`)
    storelist: IntrusiveList,
    /// List of LOAD PcodeOps (C++ `loadlist`)
    loadlist: IntrusiveList,
    /// List of RETURN PcodeOps (C++ `returnlist`)
    returnlist: IntrusiveList,
    /// List of user-defined PcodeOps (C++ `useroplist`)
    useroplist: IntrusiveList,
    /// List of retired PcodeOps (C++ `deadandgone`)
    deadandgone: Vec<OpId>,
    /// Counter for producing unique ids for each op (C++ `uintm uniqid`)
    uniqid: uintm,
}

impl Default for PcodeOpBank {
    fn default() -> Self {
        Self::new()
    }
}

impl PcodeOpBank {
    /// Construct an empty op bank (C++ `PcodeOpBank() { uniqid = 0; }`).
    pub fn new() -> PcodeOpBank {
        PcodeOpBank {
            low_bit_input: None,
            arena: OpArena::with_key(),
            optree: OpIndex::default(),
            optree_epoch: 0,
            deadlist: IntrusiveList::default(),
            alivelist: IntrusiveList::default(),
            storelist: IntrusiveList::default(),
            loadlist: IntrusiveList::default(),
            returnlist: IntrusiveList::default(),
            useroplist: IntrusiveList::default(),
            deadandgone: Vec::new(),
            uniqid: 0,
        }
    }

    /// Borrow a PcodeOp by id.
    #[inline(always)]
    pub fn get(&self, id: OpId) -> Option<&PcodeOp> {
        crate::substrate::varnode::rc_read_note_op(id);
        self.arena.get(id)
    }
    /// Mutably borrow a PcodeOp by id.
    #[inline(always)]
    pub fn get_mut(&mut self, id: OpId) -> Option<&mut PcodeOp> {
        crate::substrate::varnode::rc_read_note_op(id);
        let op = self.arena.get_mut(id)?;
        if self.low_bit_input.is_some() && op.opcode.is_some() && crate::kuna_lowbit::follows(op.code()) {
            self.low_bit_input = None;
        }
        Some(op)
    }

    /// Set the unique-id counter (C++ `setUniqId`).
    pub fn set_uniq_id(&mut self, val: uintm) {
        self.uniqid = val;
    }
    /// Get the unique-id counter (C++ `getUniqId`).
    pub fn get_uniq_id(&self) -> uintm {
        self.uniqid
    }

    /// Return `true` if there are no PcodeOps (C++ `empty`, tests `optree`).
    pub fn empty(&self) -> bool {
        self.optree.is_empty()
    }

    /// Add `op` to the dedicated op-code list for its op-code, if any
    /// (C++ `PcodeOpBank::addToCodeList`, `op.cc:911`).
    fn add_to_code_list(&mut self, op: OpId) {
        match self.arena[op].code() {
            OpCode::CPUI_STORE => self.storelist.push_back(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_LOAD => self.loadlist.push_back(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_RETURN => self.returnlist.push_back(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_CALLOTHER => {
                self.useroplist.push_back(&mut self.arena, ListKind::Code, op)
            }
            _ => {}
        }
    }

    /// Remove `op` from its dedicated op-code list, if any
    /// (C++ `PcodeOpBank::removeFromCodeList`, `op.cc:935`).
    fn remove_from_code_list(&mut self, op: OpId) {
        // An op with no opcode was never `add_to_code_list`'d (that runs only
        // after `set_opcode`), so it cannot be in any code list — guard the
        // `code()` read, which panics on a null opcode.  In C++ every reachable
        // op carries an opcode (`newOp` sets it immediately), so `op->code()` is
        // always safe; in the merged tree a pass can `new_op`/`create_at` an op
        // (opcode `None`, dead) and abandon it before assigning the opcode, and
        // the deadcode `destroyDead` sweep then reaches it here.
        if self.arena[op].opcode.is_none() {
            return;
        }
        match self.arena[op].code() {
            OpCode::CPUI_STORE => self.storelist.erase(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_LOAD => self.loadlist.erase(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_RETURN => self.returnlist.erase(&mut self.arena, ListKind::Code, op),
            OpCode::CPUI_CALLOTHER => self.useroplist.erase(&mut self.arena, ListKind::Code, op),
            _ => {}
        }
    }

    /// Clear all op-code specific lists (C++ `PcodeOpBank::clearCodeLists`).
    fn clear_code_lists(&mut self) {
        self.storelist.clear();
        self.loadlist.clear();
        self.returnlist.clear();
        self.useroplist.clear();
    }

    /// Take `n` sequence times without creating ops, so later ops are timed as
    /// if they had been created.
    pub fn reserve_uniq(&mut self, n: uintm) {
        self.uniqid = self.uniqid.wadd(n);
    }

    /// Create a PcodeOp with `inputs` empty input slots at the given Address;
    /// a fresh sequence number is assigned and the op is appended to the dead
    /// list (C++ `PcodeOpBank::create(int4,const Address&)`, `op.cc:971`).
    pub fn create_at(&mut self, inputs: int4, pc: Address) -> OpId {
        let sq = SeqNum::new(pc, self.uniqid);
        self.uniqid = self.uniqid.wadd(1);
        let op = PcodeOp::new(inputs, sq.clone());
        let id = self.arena.insert(op);
        self.optree.insert(sq, id);
        self.optree_epoch = self.optree_epoch.wrapping_add(1);
        self.arena[id].set_flag(pcodeop_flags::dead); // Start out life as dead
        self.deadlist.push_back(&mut self.arena, ListKind::Insert, id);
        id
    }

    /// Create a PcodeOp with `inputs` slots and a specific sequence number,
    /// suitable for cloning/restoring (C++ `PcodeOpBank::create(int4,const
    /// SeqNum&)`, `op.cc:987`).  The op is appended to the dead list.
    pub fn create_seq(&mut self, inputs: int4, sq: SeqNum) -> OpId {
        let op = PcodeOp::new(inputs, sq.clone());
        if sq.get_time() >= self.uniqid {
            self.uniqid = sq.get_time().wadd(1);
        }
        let id = self.arena.insert(op);
        self.optree.insert(sq, id);
        self.optree_epoch = self.optree_epoch.wrapping_add(1);
        self.arena[id].set_flag(pcodeop_flags::dead);
        self.deadlist.push_back(&mut self.arena, ListKind::Insert, id);
        id
    }

    /// Destroy/retire every PcodeOp in the dead list (C++ `destroyDead`,
    /// `op.cc:1001`).  Iterates with the cursor advanced *before* destroy, as
    /// the C++ `op = *iter++`; we snapshot the order first since `destroy`
    /// unlinks each op.
    pub fn destroy_dead(&mut self) {
        let order: Vec<OpId> = self.deadlist.iter(&self.arena, ListKind::Insert).collect();
        for op in order {
            self.destroy(op);
        }
    }

    /// Destroy/retire the given PcodeOp (C++ `destroy`, `op.cc:1019`).
    ///
    /// The op must be dead.  It is removed from `optree`, the dead list, and its
    /// op-code list, then pushed onto the retired `deadandgone` list (the arena
    /// slot is kept — the C++ keeps the heap object until container teardown so
    /// dangling pointers stay marked dead).
    ///
    /// Panics if the op is not dead (C++ `throw LowlevelError`).
    pub fn destroy(&mut self, op: OpId) {
        if !self.arena[op].is_dead() {
            panic!("Deleting integrated op"); // C++ LowlevelError (internal invariant)
        }
        self.optree.remove(self.arena[op].get_seq_num());
        self.optree_epoch = self.optree_epoch.wrapping_add(1);
        self.deadlist.erase(&mut self.arena, ListKind::Insert, op);
        self.remove_from_code_list(op);
        self.deadandgone.push(op);
    }

    /// Change the op-code of `op`, moving it between op-code lists as needed
    /// (C++ `PcodeOpBank::changeOpcode`, `op.cc:1035`).
    ///
    /// STUB(W6): `newopc` is the W6 [`TypeOp`] skeleton.
    pub fn change_opcode(&mut self, op: OpId, newopc: TypeOp) {
        if self.arena[op].opcode.is_some() {
            if self.low_bit_input.is_some() && crate::kuna_lowbit::follows(self.arena[op].code()) {
                self.low_bit_input = None;
            }
            self.remove_from_code_list(op);
        }
        self.arena[op].set_opcode(newopc);
        self.add_to_code_list(op);
    }

    /// Mark `op` alive: move it from the dead list to the alive list
    /// (C++ `markAlive`, `op.cc:1047`).
    pub fn mark_alive(&mut self, op: OpId) {
        self.deadlist.erase(&mut self.arena, ListKind::Insert, op);
        self.arena[op].clear_flag(pcodeop_flags::dead);
        self.alivelist.push_back(&mut self.arena, ListKind::Insert, op);
    }

    /// Mark `op` dead: move it from the alive list to the dead list
    /// (C++ `markDead`, `op.cc:1058`).
    pub fn mark_dead(&mut self, op: OpId) {
        self.alivelist.erase(&mut self.arena, ListKind::Insert, op);
        self.arena[op].set_flag(pcodeop_flags::dead);
        self.deadlist.push_back(&mut self.arena, ListKind::Insert, op);
    }

    /// Move `op` to right after `prev` in the dead list (C++ `insertAfterDead`,
    /// `op.cc:1069`).  Both must be dead.  Panics otherwise (C++ LowlevelError).
    pub fn insert_after_dead(&mut self, op: OpId, prev: OpId) {
        if (!self.arena[op].is_dead()) || (!self.arena[prev].is_dead()) {
            panic!("Dead move called on ops which aren't dead");
        }
        self.deadlist.erase(&mut self.arena, ListKind::Insert, op);
        // insert immediately after `prev`.
        self.deadlist.insert_after(&mut self.arena, ListKind::Insert, prev, op);
    }

    /// Insert a newly emitted raw operation before another raw operation.
    pub fn insert_before_dead(&mut self, op: OpId, before: OpId) {
        assert!(op != before && self.on_dead_list(op) && self.on_dead_list(before));
        self.deadlist.splice_range(&mut self.arena, ListKind::Insert, op, op, Some(before));
    }

    /// Move the inclusive sequence `[firstop, lastop]` to right after `prev` in
    /// the dead list (C++ `moveSequenceDead`, `op.cc:1086`).
    ///
    /// The C++ guards a degenerate move: it splices only when `prev`'s successor
    /// is not already `firstop`.
    pub fn move_sequence_dead(&mut self, firstop: OpId, lastop: OpId, prev: OpId) {
        let previter = self.arena[prev].neighbours(ListKind::Insert).1;
        // degenerate-move guard
        if previter != Some(firstop) {
            // splice [first, last] to position `previter` (insert before it)
            self.deadlist
                .splice_range(&mut self.arena, ListKind::Insert, firstop, lastop, previter);
        }
    }

    /// Mark any COPY ops in `[firstop, lastop]` as \e incidental
    /// (C++ `markIncidentalCopy`, `op.cc:1101`).  Walks the dead-list segment
    /// with the cursor advanced before any mutation.
    pub fn mark_incidental_copy(&mut self, firstop: OpId, lastop: OpId) {
        let mut iter = Some(firstop);
        let enditer = self.arena[lastop].neighbours(ListKind::Insert).1;
        while iter != enditer {
            let op = iter.expect("markIncidentalCopy: walked past list end (C++ UB)");
            iter = self.arena[op].neighbours(ListKind::Insert).1; // advance cursor before mutate
            if self.arena[op].code() == OpCode::CPUI_COPY {
                self.arena[op].set_additional_flag(pcodeop_addlflags::incidental_copy);
            }
        }
    }

    /// Find a PcodeOp by sequence number (C++ `findOp`, `op.cc:1129`).
    pub fn find_op(&self, num: &SeqNum) -> Option<OpId> {
        self.optree.get(num)
    }

    // --- optree range queries (C++ lower_bound/upper_bound) -----------------

    /// Iterate all ops in sequence-number order (C++ `beginAll`..`endAll`).
    pub fn iter_all(&self) -> impl Iterator<Item = (&SeqNum, OpId)> + '_ {
        self.optree.iter()
    }

    /// Iterate all ops at one Address (C++ `begin(addr)`..`end(addr)`,
    /// `op.cc:1176`).  The C++ range is `lower_bound(SeqNum(addr,0))` to
    /// `upper_bound(SeqNum(addr,~0))`; here `[Included(SeqNum(addr,0)),
    /// Included(SeqNum(addr,~0))]` — `SeqNum` orders by `(addr, uniq)`, and the
    /// maximal-uniq upper bound covers every op at this addr without spilling
    /// into a strictly-greater addr.
    pub fn iter_at(&self, addr: &Address) -> impl Iterator<Item = (&SeqNum, OpId)> + '_ {
        let at = addr.sort_key();
        self.optree.at_or_after(addr).take_while(move |(sq, _)| sq.get_addr().sort_key() == at)
    }

    /// The op id whose SeqNum is at or after `addr` (`optree.lower_bound(
    /// SeqNum(addr,0))`), or `None` past the end.  The raw `beginOp(addr)` the
    /// `CommentSorter` uses (no `target()` backward scan).
    pub fn first_op_at_or_after(&self, addr: &Address) -> Option<OpId> {
        self.optree.at_or_after(addr).next().map(|(_, id)| id)
    }

    /// The first optree entry strictly greater than `sq` (C++ `++op_state`).
    /// O(log n) range search — the ActionPool op-cursor advance, which the
    /// C++ does in O(1) by incrementing a `PcodeOpTree::const_iterator`.
    /// The [`OpId`] of the first optree entry strictly after `sq` (C++
    /// `++op_state` then deref), or `None` when `sq` is the last.
    ///
    /// The id-only form exists so the pool cursor can memoize the successor from
    /// the same search that decides whether one exists, instead of searching once
    /// to test and again to dereference.
    pub fn first_after_seq_id(&self, sq: &SeqNum) -> Option<OpId> {
        self.first_after_seq(sq).map(|(_, id)| id)
    }

    /// (kuna) A counter that changes whenever the optree gains or loses an
    /// entry.  Equal values across two observations mean the tree holds exactly
    /// the same keys in the same order, so a run of successors read at the first
    /// observation is still the run [`Self::first_after_seq_id`] would return
    /// one at a time.
    pub fn optree_epoch(&self) -> u64 {
        self.optree_epoch
    }

    /// (kuna) Up to `n` optree entries strictly after `sq`, in order — one tree
    /// descent instead of `n` of them.  The ActionPool cursor reads its
    /// successors this way: the C++ advances a `PcodeOpTree::const_iterator` in
    /// O(1), where re-deriving each position from a [`SeqNum`] costs a range
    /// search per op per rule pass in the decompiler's innermost loop.
    pub fn ops_after_seq(&self, sq: &SeqNum, n: usize, out: &mut Vec<OpId>) {
        out.clear();
        for (_, id) in self.optree.after(sq).take(n) {
            out.push(id);
        }
    }

    pub fn first_after_seq(&self, sq: &SeqNum) -> Option<(&SeqNum, OpId)> {
        self.optree.after(sq).next()
    }

    /// The op id immediately before `op` in SeqNum order (C++ `--opiter`), or
    /// `None` if `op` is already the first op (`opiter == beginOpAll()`).
    pub fn op_before(&self, op: OpId) -> Option<OpId> {
        self.optree.before(self.arena.get(op)?.get_seq_num())
    }

    /// The last op id in SeqNum order (C++ `--endOpAll()` on a non-empty tree),
    /// or `None` if the bank is empty.
    pub fn last_op_all(&self) -> Option<OpId> {
        self.optree.iter().next_back().map(|(_, id)| id)
    }

    /// Find the first executing PcodeOp at or after `addr`, pre-block-layout
    /// (C++ `PcodeOpBank::target`, `op.cc:1119`).
    ///
    /// The C++ takes `lower_bound(SeqNum(addr,0))` then calls `op->target()`,
    /// which scans backward (over the dead-list / basic-block walk) to the
    /// instruction-start op.  That backward scan is block/dead-list-mediated
    /// (STUB(W3)); here we return the lower-bound op id and the caller
    /// (`funcdata_op`) runs `target()` on it.  Returns `None` when no op is at
    /// or after `addr`.
    pub fn target_lower_bound(&self, addr: &Address) -> Option<OpId> {
        self.first_op_at_or_after(addr)
    }

    /// Iterate the op ids of a dedicated op-code list in list order
    /// (C++ `begin(opc)`..`end(opc)`, `op.cc:1188`).  Op-codes without a
    /// dedicated list yield an empty iteration (the C++ returns
    /// `alivelist.end()..alivelist.end()`).
    pub fn iter_code(&self, opc: OpCode) -> Box<dyn Iterator<Item = OpId> + '_> {
        match opc {
            OpCode::CPUI_STORE => Box::new(self.storelist.iter(&self.arena, ListKind::Code)),
            OpCode::CPUI_LOAD => Box::new(self.loadlist.iter(&self.arena, ListKind::Code)),
            OpCode::CPUI_RETURN => Box::new(self.returnlist.iter(&self.arena, ListKind::Code)),
            OpCode::CPUI_CALLOTHER => {
                Box::new(self.useroplist.iter(&self.arena, ListKind::Code))
            }
            _ => Box::new(std::iter::empty()),
        }
    }

    /// Iterate the alive list in order (C++ `beginAlive`..`endAlive`).
    pub fn iter_alive(&self) -> impl Iterator<Item = OpId> + '_ {
        self.alivelist.iter(&self.arena, ListKind::Insert)
    }

    /// Successor of a live op during a pass that leaves list membership intact.
    pub(crate) fn alive_next(&self, op: OpId) -> Option<OpId> {
        let o = &self.arena[op];
        debug_assert!(!o.is_dead());
        o.neighbours(ListKind::Insert).1
    }

    /// Iterate the dead list in order (C++ `beginDead`..`endDead`).
    pub fn iter_dead(&self) -> impl Iterator<Item = OpId> + '_ {
        self.deadlist.iter(&self.arena, ListKind::Insert)
    }

    /// `true` if `op` is currently linked into the dead list.
    ///
    /// The `dead` flag alone is not sufficient: [`destroy`](Self::destroy) retires
    /// an op to `deadandgone` with the flag still set (the C++ keeps the heap
    /// object marked dead), so membership is the flag plus a live link — or being
    /// the head, for a single-element list.
    pub fn on_dead_list(&self, op: OpId) -> bool {
        match self.arena.get(op) {
            None => false,
            Some(o) => {
                if !o.is_dead() {
                    return false;
                }
                let (prev, next) = o.neighbours(ListKind::Insert);
                prev.is_some() || next.is_some() || self.deadlist.head == Some(op)
            }
        }
    }

    /// First op of the dead list (C++ `beginDead()`), or `None` when empty.
    pub fn dead_front(&self) -> Option<OpId> {
        self.deadlist.head
    }

    /// Last op of the dead list (C++ `--endDead()`), or `None` when empty.
    pub fn dead_back(&self) -> Option<OpId> {
        self.deadlist.tail
    }

    /// The dead-list successor of `op` (C++ `++insertiter`), or `None` when `op`
    /// is last or is not on the dead list at all.
    pub fn dead_next(&self, op: OpId) -> Option<OpId> {
        if !self.on_dead_list(op) {
            return None;
        }
        self.arena[op].neighbours(ListKind::Insert).1
    }

    /// The dead-list predecessor of `op` (C++ `--insertiter`), or `None` when
    /// `op` is first or is not on the dead list at all.
    pub fn dead_prev(&self, op: OpId) -> Option<OpId> {
        if !self.on_dead_list(op) {
            return None;
        }
        self.arena[op].neighbours(ListKind::Insert).0
    }

    /// Number of ops in the alive list.
    pub fn num_alive(&self) -> usize {
        self.alivelist.len()
    }
    /// Number of ops in the dead list.
    pub fn num_dead(&self) -> usize {
        self.deadlist.len()
    }

    /// Clear all PcodeOps from the bank (C++ `PcodeOpBank::clear`, `op.cc:1224`).
    /// Resets `uniqid` to 0.
    pub fn clear(&mut self) {
        // The C++ deletes the alive/dead/deadandgone heap objects; here we drop
        // the whole arena.  Clear all lists and the optree, reset uniqid.
        self.low_bit_input = None;
        self.arena.clear();
        self.optree.clear();
        self.alivelist.clear();
        self.deadlist.clear();
        self.clear_code_lists();
        self.deadandgone.clear();
        self.uniqid = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_base::types::int4;

    use crate::dtype::{type_metatype, Datatype};
    use crate::varnode::VarnodeBank;

    fn dt(size: int4) -> Rc<Datatype> {
        Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
    }

    /// const(0), unique(1), ram(2, 8-byte addressable).
    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn ram(m: &AddrSpaceManager, off: u64) -> Address {
        let spc = Rc::clone(m.get_space(2).unwrap());
        Address::new(spc, off)
    }

    /// Minimal TypeOp stub values for the op-codes the bank tests touch.
    fn typeop(opc: OpCode) -> TypeOp {
        // Flags don't matter for the list-bucketing tests; name is the symbol.
        TypeOp::new(opc, 0, format!("{opc:?}"))
    }

    #[test]
    fn accessors_keep_id_validity() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let retired = bank.create_at(1, ram(&m, 0x100));
        bank.get_mut(retired).unwrap().set_order(7);
        assert_eq!(bank.get(retired).unwrap().get_seq_num().get_order(), 7);
        bank.destroy(retired);
        assert!(bank.get(retired).is_some());
        assert!(bank.get_mut(retired).is_some());

        bank.clear();
        let live = bank.create_at(1, ram(&m, 0x200));
        assert_ne!(retired, live);
        let null = <OpId as slotmap::Key>::null();
        for id in [retired, null] {
            assert!(bank.get(id).is_none());
            assert!(bank.get_mut(id).is_none());
        }
        assert!(bank.get(live).is_some());
        assert!(bank.get_mut(live).is_some());
        bank.clear();
        assert!(bank.get(live).is_none());
        assert!(bank.get_mut(live).is_none());
    }

    /// A SUBPIECE whose byte offset is negative as an `int4` reads past the
    /// word, as the unsigned `sz1 < sizeof(uintb)` of C++ `getNZMaskLocal` has it.
    #[test]
    fn nz_mask_of_a_subpiece_past_the_word() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let mut bank = PcodeOpBank::new();
        let constant = Rc::clone(m.get_space(0).unwrap());
        for (insize, expected) in [(4, 0), (16, uintb::MAX)] {
            let input = vbank.create(insize, ram(&m, 0x1000), dt(insize));
            vbank.get_mut(input).unwrap().set_nz_mask(0xffff_ffff);
            let offset = vbank.create(4, Address::new(Rc::clone(&constant), (-4i64) as u64), dt(4));
            let output = vbank.create(8, ram(&m, 0x2000), dt(8));
            let op = bank.create_at(2, ram(&m, 0x100));
            bank.change_opcode(op, typeop(OpCode::CPUI_SUBPIECE));
            let subpiece = bank.get_mut(op).unwrap();
            subpiece.set_input(Some(input), 0);
            subpiece.set_input(Some(offset), 1);
            subpiece.set_output(Some(output));
            let mask = get_nz_mask_local(bank.get(op).unwrap(), &vbank, false, &|_| false);
            assert_eq!(mask, expected, "{insize}-byte input");
        }
    }

    // --- allocation-order monotonicity ------------------------------------

    #[test]
    fn uniqid_monotonic_and_seqnum_time() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(2, ram(&m, 0x100));
        let b = bank.create_at(1, ram(&m, 0x100));
        let c = bank.create_at(0, ram(&m, 0x200));
        // uniqid feeds SeqNum::uniq one-up from 0.
        assert_eq!(bank.get(a).unwrap().get_time(), 0);
        assert_eq!(bank.get(b).unwrap().get_time(), 1);
        assert_eq!(bank.get(c).unwrap().get_time(), 2);
        assert_eq!(bank.get_uniq_id(), 3);
        // input slots reserved, all null
        assert_eq!(bank.get(a).unwrap().num_input(), 2);
        assert_eq!(bank.get(a).unwrap().get_in(0), None);
    }

    #[test]
    fn create_seq_advances_uniqid() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        // A specific high seqnum bumps uniqid to time+1.
        let sq = SeqNum::new(ram(&m, 0x10), 41);
        let _id = bank.create_seq(1, sq);
        assert_eq!(bank.get_uniq_id(), 42);
        // A later create_at uses the bumped uniqid.
        let id2 = bank.create_at(0, ram(&m, 0x20));
        assert_eq!(bank.get(id2).unwrap().get_time(), 42);
        assert_eq!(bank.get_uniq_id(), 43);
    }

    // --- optree iteration order -------------------------------------------

    #[test]
    fn optree_iteration_is_seqnum_order() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        // Create out of address order; optree must sort by (addr, uniq).
        let _hi = bank.create_at(0, ram(&m, 0x200)); // uniq 0
        let _lo = bank.create_at(0, ram(&m, 0x100)); // uniq 1
        let _mid = bank.create_at(0, ram(&m, 0x100)); // uniq 2 (same addr as lo)
        let times: Vec<u32> = bank.iter_all().map(|(k, _)| k.get_time()).collect();
        // addr 0x100 first: lo(uniq1) then mid(uniq2); then addr 0x200: hi(uniq0)
        assert_eq!(times, vec![1, 2, 0]);
    }

    /// The buffered run the ActionPool cursor reads must be exactly the
    /// sequence its one-at-a-time predecessor produced.
    #[test]
    fn ops_after_seq_matches_repeated_first_after() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        for off in [0x100u64, 0x108, 0x110, 0x118, 0x120] {
            bank.create_at(0, ram(&m, off));
            bank.create_at(0, ram(&m, off)); // two ops per address
        }
        let first = bank.iter_all().next().map(|(k, _)| k.clone()).unwrap();
        let mut one_at_a_time = Vec::new();
        let mut cur = first.clone();
        while let Some((k, id)) = bank.first_after_seq(&cur) {
            let k = k.clone();
            one_at_a_time.push(id);
            cur = k;
        }
        let mut run = Vec::new();
        bank.ops_after_seq(&first, 64, &mut run);
        assert_eq!(run, one_at_a_time);
        // A short run truncates rather than skipping.
        bank.ops_after_seq(&first, 3, &mut run);
        assert_eq!(run, one_at_a_time[..3].to_vec());
    }

    /// The epoch is what tells a buffered run it is still valid, so it must
    /// move on both halves of the optree's mutation surface.
    #[test]
    fn optree_epoch_moves_on_insert_and_destroy() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let e0 = bank.optree_epoch();
        let a = bank.create_at(0, ram(&m, 0x100));
        let e1 = bank.optree_epoch();
        assert_ne!(e0, e1, "creating an op must move the epoch");
        bank.create_seq(0, SeqNum::new(ram(&m, 0x200), 99));
        let e2 = bank.optree_epoch();
        assert_ne!(e1, e2, "create_seq must move the epoch");
        bank.destroy(a);
        assert_ne!(e2, bank.optree_epoch(), "destroying an op must move the epoch");
    }

    #[test]
    fn iter_at_address_bounds() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let _a = bank.create_at(0, ram(&m, 0x100)); // uniq 0
        let _b = bank.create_at(0, ram(&m, 0x200)); // uniq 1
        let _c = bank.create_at(0, ram(&m, 0x100)); // uniq 2
        // only the two ops at 0x100, in uniq order
        let at: Vec<u32> = bank.iter_at(&ram(&m, 0x100)).map(|(k, _)| k.get_time()).collect();
        assert_eq!(at, vec![0, 2]);
        let at2: Vec<u32> = bank.iter_at(&ram(&m, 0x200)).map(|(k, _)| k.get_time()).collect();
        assert_eq!(at2, vec![1]);
        // target_lower_bound at 0x150 -> first op at-or-after == the 0x200 op
        let tgt = bank.target_lower_bound(&ram(&m, 0x150)).unwrap();
        assert_eq!(bank.get(tgt).unwrap().get_addr().get_offset(), 0x200);
    }

    // --- alive/dead list splice semantics vs a Vec model ------------------

    #[test]
    fn mark_alive_dead_roundtrip() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(0, ram(&m, 0x10));
        let b = bank.create_at(0, ram(&m, 0x20));
        let c = bank.create_at(0, ram(&m, 0x30));
        // all start dead, in creation order
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![a, b, c]);
        assert_eq!(bank.num_dead(), 3);
        // mark b alive: dead -> [a, c], alive -> [b]
        bank.mark_alive(b);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![a, c]);
        assert_eq!(bank.iter_alive().collect::<Vec<_>>(), vec![b]);
        assert!(!bank.get(b).unwrap().is_dead());
        // mark a alive too: alive append-order -> [b, a]
        bank.mark_alive(a);
        assert_eq!(bank.iter_alive().collect::<Vec<_>>(), vec![b, a]);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![c]);
        // mark b dead again: appended to dead tail -> [c, b]
        bank.mark_dead(b);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![c, b]);
        assert_eq!(bank.iter_alive().collect::<Vec<_>>(), vec![a]);
    }

    /// The O(1) dead-list cursor must agree with a full `iter_dead()` scan for
    /// every position, and must report non-membership (alive, or destroyed) as
    /// `None` exactly as the scan did.
    #[test]
    fn dead_cursor_matches_a_full_scan() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        assert_eq!(bank.dead_front(), None);
        assert_eq!(bank.dead_back(), None);
        let ops: Vec<OpId> = (0..5).map(|i| bank.create_at(0, ram(&m, 0x10 * i))).collect();

        let scan: Vec<OpId> = bank.iter_dead().collect();
        assert_eq!(scan, ops);
        assert_eq!(bank.dead_front(), Some(ops[0]));
        assert_eq!(bank.dead_back(), Some(ops[4]));
        // Forward: dead_next(scan[i]) == scan[i+1], None at the tail.
        for (i, &op) in scan.iter().enumerate() {
            assert_eq!(bank.dead_next(op), scan.get(i + 1).copied(), "next of #{i}");
            assert_eq!(
                bank.dead_prev(op),
                if i == 0 { None } else { Some(scan[i - 1]) },
                "prev of #{i}"
            );
        }
        // An op on the ALIVE list shares the `insertiter` links, so membership --
        // not just "has a link" -- is what the cursor must test.
        bank.mark_alive(ops[2]);
        assert_eq!(bank.dead_next(ops[2]), None);
        assert_eq!(bank.dead_prev(ops[2]), None);
        assert_eq!(bank.dead_next(ops[1]), Some(ops[3]));
        assert_eq!(bank.dead_prev(ops[3]), Some(ops[1]));
        // A destroyed op keeps the `dead` flag but leaves the list.
        bank.destroy(ops[0]);
        assert_eq!(bank.dead_next(ops[0]), None);
        assert_eq!(bank.dead_prev(ops[0]), None);
        assert_eq!(bank.dead_front(), Some(ops[1]));
        // Single element: front == back, no neighbours.
        bank.destroy(ops[3]);
        bank.destroy(ops[4]);
        assert_eq!(bank.dead_front(), Some(ops[1]));
        assert_eq!(bank.dead_back(), Some(ops[1]));
        assert_eq!(bank.dead_next(ops[1]), None);
        assert_eq!(bank.dead_prev(ops[1]), None);
    }

    /// `first_after_seq_id` is the id-only form the pool cursor memoizes; it must
    /// name the same op `first_after_seq` does at every position.
    #[test]
    fn first_after_seq_id_agrees_with_first_after_seq() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let ops: Vec<OpId> = (0..4).map(|i| bank.create_at(0, ram(&m, 0x10 * i))).collect();
        for &op in &ops {
            let sq = bank.get(op).unwrap().get_seq_num().clone();
            assert_eq!(bank.first_after_seq_id(&sq), bank.first_after_seq(&sq).map(|(_, id)| id));
        }
        let last = bank.get(*ops.last().unwrap()).unwrap().get_seq_num().clone();
        assert_eq!(bank.first_after_seq_id(&last), None);
    }

    #[test]
    fn insert_after_dead_places_correctly() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(0, ram(&m, 0x10));
        let b = bank.create_at(0, ram(&m, 0x20));
        let c = bank.create_at(0, ram(&m, 0x30));
        // dead == [a, b, c]; move c after a -> [a, c, b]
        bank.insert_after_dead(c, a);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![a, c, b]);
    }

    /// moveSequenceDead must match a Vec splice reference for the inclusive
    /// range, including the C++ degenerate-move guard.
    #[test]
    fn move_sequence_dead_vs_vec_model() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let ops: Vec<OpId> = (0..6).map(|i| bank.create_at(0, ram(&m, 0x10 * i))).collect();
        // dead == [0,1,2,3,4,5]; move [1,2,3] to after 4 -> [0,4,1,2,3,5]
        bank.move_sequence_dead(ops[1], ops[3], ops[4]);
        let want = vec![ops[0], ops[4], ops[1], ops[2], ops[3], ops[5]];
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), want);
        // degenerate move: firstop already immediately follows prev -> unchanged
        let before = bank.iter_dead().collect::<Vec<_>>();
        // 1 currently follows 4; "after 4" is the no-op case for firstop=1
        bank.move_sequence_dead(ops[1], ops[1], ops[4]);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), before);
    }

    // --- per-opcode code lists in insertion order --------------------------

    #[test]
    fn code_lists_bucket_in_insertion_order() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let s1 = bank.create_at(3, ram(&m, 0x10));
        let l1 = bank.create_at(2, ram(&m, 0x20));
        let s2 = bank.create_at(3, ram(&m, 0x30));
        let r1 = bank.create_at(1, ram(&m, 0x40));
        bank.change_opcode(s1, typeop(OpCode::CPUI_STORE));
        bank.change_opcode(l1, typeop(OpCode::CPUI_LOAD));
        bank.change_opcode(s2, typeop(OpCode::CPUI_STORE));
        bank.change_opcode(r1, typeop(OpCode::CPUI_RETURN));
        // store list in insertion order
        assert_eq!(bank.iter_code(OpCode::CPUI_STORE).collect::<Vec<_>>(), vec![s1, s2]);
        assert_eq!(bank.iter_code(OpCode::CPUI_LOAD).collect::<Vec<_>>(), vec![l1]);
        assert_eq!(bank.iter_code(OpCode::CPUI_RETURN).collect::<Vec<_>>(), vec![r1]);
        // a non-bucketed opcode yields empty
        assert_eq!(bank.iter_code(OpCode::CPUI_INT_ADD).count(), 0);
    }

    #[test]
    fn change_opcode_moves_between_code_lists() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(2, ram(&m, 0x10));
        bank.change_opcode(a, typeop(OpCode::CPUI_STORE));
        assert_eq!(bank.iter_code(OpCode::CPUI_STORE).collect::<Vec<_>>(), vec![a]);
        // re-assign to LOAD: must leave store list, join load list
        bank.change_opcode(a, typeop(OpCode::CPUI_LOAD));
        assert_eq!(bank.iter_code(OpCode::CPUI_STORE).count(), 0);
        assert_eq!(bank.iter_code(OpCode::CPUI_LOAD).collect::<Vec<_>>(), vec![a]);
        assert_eq!(bank.get(a).unwrap().code(), OpCode::CPUI_LOAD);
    }

    // --- destroy / destroyDead / clear ------------------------------------

    #[test]
    fn destroy_dead_op_removes_from_optree_and_lists() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(2, ram(&m, 0x10));
        bank.change_opcode(a, typeop(OpCode::CPUI_STORE));
        let b = bank.create_at(0, ram(&m, 0x20));
        assert_eq!(bank.optree.len(), 2);
        bank.destroy(a); // a is dead
        assert_eq!(bank.optree.len(), 1);
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![b]);
        assert_eq!(bank.iter_code(OpCode::CPUI_STORE).count(), 0);
        assert!(bank.find_op(&SeqNum::new(ram(&m, 0x10), 0)).is_none());
    }

    #[test]
    #[should_panic(expected = "Deleting integrated op")]
    fn destroy_alive_op_panics() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(0, ram(&m, 0x10));
        bank.mark_alive(a);
        bank.destroy(a); // not dead -> panic
    }

    #[test]
    fn destroy_dead_clears_dead_list() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        // Ops carry an opcode by the time they are destroyed (the real flow
        // runs changeOpcode right after create); removeFromCodeList reads it.
        let a = bank.create_at(0, ram(&m, 0x10));
        let b = bank.create_at(0, ram(&m, 0x20));
        bank.change_opcode(a, typeop(OpCode::CPUI_INT_ADD));
        bank.change_opcode(b, typeop(OpCode::CPUI_STORE));
        assert_eq!(bank.num_dead(), 2);
        bank.destroy_dead();
        assert_eq!(bank.num_dead(), 0);
        assert!(bank.empty());
        // the STORE op left its dedicated code list too
        assert_eq!(bank.iter_code(OpCode::CPUI_STORE).count(), 0);
    }

    #[test]
    fn clear_resets_uniqid_and_everything() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(2, ram(&m, 0x10));
        bank.change_opcode(a, typeop(OpCode::CPUI_LOAD));
        bank.mark_alive(a);
        bank.clear();
        assert!(bank.empty());
        assert_eq!(bank.get_uniq_id(), 0);
        assert_eq!(bank.num_alive(), 0);
        assert_eq!(bank.num_dead(), 0);
        assert_eq!(bank.iter_code(OpCode::CPUI_LOAD).count(), 0);
    }

    // --- markIncidentalCopy (cursor-while-mutating) ------------------------

    #[test]
    fn mark_incidental_copy_marks_only_copies_in_range() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(1, ram(&m, 0x10));
        let b = bank.create_at(1, ram(&m, 0x20));
        let c = bank.create_at(1, ram(&m, 0x30));
        let d = bank.create_at(1, ram(&m, 0x40));
        bank.change_opcode(a, typeop(OpCode::CPUI_COPY));
        bank.change_opcode(b, typeop(OpCode::CPUI_INT_ADD));
        bank.change_opcode(c, typeop(OpCode::CPUI_COPY));
        bank.change_opcode(d, typeop(OpCode::CPUI_COPY));
        // mark [a, c]: a and c are COPY (marked), b is ADD (skipped), d is out of range
        bank.mark_incidental_copy(a, c);
        assert!(bank.get(a).unwrap().is_incidental_copy());
        assert!(!bank.get(b).unwrap().is_incidental_copy());
        assert!(bank.get(c).unwrap().is_incidental_copy());
        assert!(!bank.get(d).unwrap().is_incidental_copy());
    }

    // --- PcodeOp slot / input mutation -------------------------------------

    #[test]
    fn input_slots_follow_edits_across_the_inline_boundary() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let values: Vec<_> = (0..75).map(|i| bank.create(4, ram(&m, 0x40 + 4 * i), dt(4))).collect();
        let check = |op: &PcodeOp| {
            for &vn in &values {
                let expected: Vec<_> =
                    (0..op.num_input()).filter(|&i| op.get_in(i) == Some(vn)).collect();
                let mut actual = Vec::new();
                op.visit_input_slots(vn, |i| actual.push(i));
                assert_eq!(actual, expected);
                assert_eq!(op.get_slot(vn), expected.first().copied().unwrap_or(op.num_input()));
            }
        };
        let mut op = PcodeOp::new(0, SeqNum::new(ram(&m, 0x100), 0));
        for n in [0, 1, 2, 3, 4, 63, 64, 241, 1] {
            op.set_num_inputs(n);
            for i in 0..n {
                if i % 9 != 4 {
                    op.set_input(Some(values[i as usize % 37]), i);
                }
            }
            check(&op);
            let original = op.clone();
            for i in [0, 1, 2, 54, n].into_iter().filter(|&i| i <= n) {
                op.insert_input(i);
                check(&op);
                op.set_input(Some(values[3]), i);
                check(&op);
                op.clear_input(i);
                check(&op);
                op.remove_input(i);
                check(&op);
            }
            check(&original);
        }
    }

    #[test]
    fn inputs_match_a_nullable_vector_across_inline_boundary() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let values = [0, 4, 8, 12].map(|i| bank.create(4, ram(&m, 0x40 + i), dt(4)));
        let mut op = PcodeOp::new(0, SeqNum::new(ram(&m, 0x100), 0));
        let mut expected = Vec::new();
        let mut state = 17_u32;
        for _ in 0..4096 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = expected.len();
            let i = (state >> 8) as usize % n.max(1);
            match state % 10 {
                0 => {
                    let count = (state >> 16) as usize % 12;
                    expected = vec![None; count];
                    op.set_num_inputs(count as int4);
                }
                1..=3 if n != 0 => {
                    expected.remove(i);
                    op.remove_input(i as int4);
                }
                4 if n != 0 => {
                    expected[i] = None;
                    op.clear_input(i as int4);
                }
                5..=7 if n != 0 => {
                    let v = values[(state >> 24) as usize % values.len()];
                    expected[i] = Some(v);
                    op.set_input(Some(v), i as int4);
                }
                _ => {
                    let at = (state >> 12) as usize % (n + 1);
                    expected.insert(at, None);
                    op.insert_input(at as int4);
                }
            }
            assert_eq!(op.num_input() as usize, expected.len());
            assert_eq!(op.get_in(-1), None);
            for i in 0..expected.len() + 2 {
                assert_eq!(op.get_in(i as int4), expected.get(i).copied().flatten());
            }
            for id in values {
                let slot = expected.iter().position(|&v| v == Some(id)).unwrap_or(expected.len());
                assert_eq!(op.get_slot(id), slot as int4);
            }
        }
    }

    #[test]
    fn canonical_and_custom_descriptors_survive_opcode_changes() {
        let mut op = PcodeOp::new(2, SeqNum::default());
        assert!(op.get_opcode().is_none());
        for &code in crate::typeop::REGISTERED_OPCODES {
            let canonical = crate::typeop::type_op_for(code);
            op.set_opcode(canonical.clone());
            assert_eq!(op.code(), code);
            assert_eq!(op.get_op_name(), canonical.get_name());
            assert_eq!(op.get_opcode().unwrap().get_flags(), canonical.get_flags());
            assert!(op.details.as_ref().is_none_or(|d| d.custom_opcode.is_none()));
            op.set_opcode(TypeOp::new(code, 0, format!("local {code:?}")));
            let copy = op.clone();
            assert_eq!(copy.get_op_name(), format!("local {code:?}"));
            assert_eq!(copy.get_opcode().unwrap().get_flags(), 0);
        }
        op.set_opcode(TypeOp::new(OpCode::CPUI_MAX, 0, "sentinel"));
        assert_eq!(op.get_op_name(), "sentinel");
    }

    #[test]
    fn opcode_links_coexist_with_extra_inputs_and_descriptors() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let input = vbank.create(4, ram(&m, 0x10), dt(4));
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(2, ram(&m, 0x20));
        let b = bank.create_at(2, ram(&m, 0x30));
        let op = bank.get_mut(a).unwrap();
        op.set_opcode(crate::typeop::type_op_for(OpCode::CPUI_INT_ADD));
        op.set_prev(ListKind::Code, None);
        op.set_next(ListKind::Code, None);
        assert!(op.details.is_none());
        op.set_next(ListKind::Code, Some(b));
        op.insert_input(2);
        op.set_input(Some(input), 2);
        op.set_opcode(TypeOp::new(OpCode::CPUI_LOAD, 0, "special"));
        let copy = op.clone();
        op.set_num_inputs(1);
        assert_eq!(op.neighbours(ListKind::Code), (None, Some(b)));
        assert_eq!(op.get_op_name(), "special");
        op.set_next(ListKind::Code, None);
        op.set_opcode(crate::typeop::type_op_for(OpCode::CPUI_INT_ADD));
        assert_eq!(op.get_in(2), None);
        assert_eq!(op.neighbours(ListKind::Code), (None, None));
        assert_eq!(copy.get_in(2), Some(input));
        assert_eq!(copy.get_op_name(), "special");
        assert_eq!(copy.neighbours(ListKind::Code), (None, Some(b)));
    }

    #[test]
    fn get_slot_and_input_mutation() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let v0 = vbank.create(4, ram(&m, 0x10), dt(4));
        let v1 = vbank.create(4, ram(&m, 0x20), dt(4));
        let mut op = PcodeOp::new(2, SeqNum::new(ram(&m, 0x100), 0));
        op.set_input(Some(v0), 0);
        op.set_input(Some(v1), 1);
        assert_eq!(op.get_slot(v0), 0);
        assert_eq!(op.get_slot(v1), 1);
        // absent varnode -> numInput (C++ returns i==n, not -1)
        let vx = vbank.create(4, ram(&m, 0x30), dt(4));
        assert_eq!(op.get_slot(vx), 2);
        // removeInput renumbers
        op.remove_input(0);
        assert_eq!(op.num_input(), 1);
        assert_eq!(op.get_in(0), Some(v1));
        // insertInput shifts
        op.insert_input(0);
        assert_eq!(op.num_input(), 2);
        assert_eq!(op.get_in(0), None);
        assert_eq!(op.get_in(1), Some(v1));
    }

    /// The basic-block membership (third intrusive list) is driven by the
    /// block wave via the per-op `set_basic_prev`/`set_basic_next` links the
    /// C++ caches as `basiciter`; verify they round-trip.
    #[test]
    fn basic_block_membership_links_roundtrip() {
        let m = build_manager();
        let mut bank = PcodeOpBank::new();
        let a = bank.create_at(0, ram(&m, 0x10));
        let b = bank.create_at(0, ram(&m, 0x20));
        let c = bank.create_at(0, ram(&m, 0x30));
        // model a per-block list [a, b, c] by wiring the basic links directly
        bank.get_mut(a).unwrap().set_basic_next(Some(b));
        bank.get_mut(b).unwrap().set_basic_prev(Some(a));
        bank.get_mut(b).unwrap().set_basic_next(Some(c));
        bank.get_mut(c).unwrap().set_basic_prev(Some(b));
        assert_eq!(bank.get(a).unwrap().basic_neighbours(), (None, Some(b)));
        assert_eq!(bank.get(b).unwrap().basic_neighbours(), (Some(a), Some(c)));
        assert_eq!(bank.get(c).unwrap().basic_neighbours(), (Some(b), None));
        // the basic membership is independent of the alive/dead (insert) list
        assert_eq!(bank.iter_dead().collect::<Vec<_>>(), vec![a, b, c]);
    }

    #[test]
    fn set_opcode_caches_flags() {
        let m = build_manager();
        let mut op = PcodeOp::new(2, SeqNum::new(ram(&m, 0x100), 0));
        // pretend INT_ADD is binary|commutative
        let flags = pcodeop_flags::binary | pcodeop_flags::commutative;
        op.set_opcode(TypeOp::new(OpCode::CPUI_INT_ADD, flags, "+"));
        assert!(op.is_commutative());
        assert_eq!(op.get_eval_type(), pcodeop_flags::binary);
        assert_eq!(op.code(), OpCode::CPUI_INT_ADD);
        // reassigning to a non-commutative op-code clears the opcode-derived bits
        op.set_opcode(TypeOp::new(OpCode::CPUI_COPY, pcodeop_flags::unary, "copy"));
        assert!(!op.is_commutative());
        assert_eq!(op.get_eval_type(), pcodeop_flags::unary);
    }

    #[test]
    fn struct_gen_advances_on_every_structure_mutation() {
        let m = build_manager();
        let mut op = PcodeOp::new(2, SeqNum::new(ram(&m, 0x100), 0));
        assert_eq!(op.struct_gen(), 0);
        op.set_opcode(TypeOp::new(OpCode::CPUI_INT_ADD, pcodeop_flags::binary, "+"));
        assert_eq!(op.struct_gen(), 1);
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let v = vbank.create(4, ram(&m, 0x10), dt(4));
        op.set_output(Some(v));
        assert_eq!(op.struct_gen(), 2);
        op.set_num_inputs(2);
        assert_eq!(op.struct_gen(), 3);
        op.set_input(Some(v), 0);
        assert_eq!(op.struct_gen(), 4);
        op.clear_input(0);
        assert_eq!(op.struct_gen(), 5);
        op.insert_input(1);
        assert_eq!(op.struct_gen(), 6);
        op.remove_input(1);
        assert_eq!(op.struct_gen(), 7);
        // A zero-input removal is a no-op and must not advance the clock.
        op.set_num_inputs(0);
        let before = op.struct_gen();
        op.remove_input(0);
        assert_eq!(op.struct_gen(), before);
    }

    // --- get_repeat_slot ---------------------------------------------------

    #[test]
    fn get_repeat_slot_handles_duplicate_inputs() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let v = vbank.create(4, ram(&m, 0x10), dt(4));
        let w = vbank.create(4, ram(&m, 0x20), dt(4));
        // op with v in slots 0 and 2, w in slot 1
        let mut op = PcodeOp::new(3, SeqNum::new(ram(&m, 0x100), 0));
        op.set_input(Some(v), 0);
        op.set_input(Some(w), 1);
        op.set_input(Some(v), 2);
        let self_id: OpId = slotmap::SlotMap::<OpId, ()>::with_key().insert(());
        // first occurrence (empty prefix -> count 1) returns first_slot
        assert_eq!(op.get_repeat_slot(v, 0, &[], self_id), 0);
        // second occurrence: prefix contains one earlier hit of self -> count 2
        assert_eq!(op.get_repeat_slot(v, 0, &[self_id], self_id), 2);
    }

    // --- PieceNode / gather_pieces ----------------------------------------

    /// A single-level CONCAT tree `PIECE(hi@4, lo@0)` over two free (leaf)
    /// Varnodes is gathered into two leaf nodes.  In a little-endian space, slot 0
    /// (the most-significant input) gets type-offset == in1->getSize(), slot 1
    /// (least-significant) gets type-offset 0 (C++ `PieceNode::gatherPieces` byte
    /// math, `op.cc:900`).
    #[test]
    fn gather_pieces_single_level_two_leaves() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let mut obank = PcodeOpBank::new();

        // out @ ram:0 (8 bytes), built from hi @ ram:4 (4b) and lo @ ram:0 (4b).
        let lo = vbank.create(4, ram(&m, 0x0), dt(4));
        let hi = vbank.create(4, ram(&m, 0x4), dt(4));
        let out = vbank.create(8, ram(&m, 0x0), dt(8));

        let pieceop = obank.create_at(2, ram(&m, 0x100));
        {
            let o = obank.get_mut(pieceop).unwrap();
            o.set_opcode(typeop(OpCode::CPUI_PIECE));
            o.set_input(Some(hi), 0); // most-significant
            o.set_input(Some(lo), 1); // least-significant
            o.set_output(Some(out));
        }
        // Link the output's def + the inputs' descend so the bank reads are
        // consistent (gather_pieces only reads code()/get_in/get_size here).
        vbank.add_descend(hi, pieceop).unwrap();
        vbank.add_descend(lo, pieceop).unwrap();

        let mut stack: Vec<PieceNode> = Vec::new();
        gather_pieces(&mut stack, &obank, &vbank, out, pieceop, 0, 0);

        // Both inputs are free (no def) -> leaves; the recursion stops at them.
        assert_eq!(stack.len(), 2);
        // slot 0 (hi) -> offset = in1(lo)->getSize() = 4; slot 1 (lo) -> offset 0.
        assert_eq!(stack[0].get_slot(), 0);
        assert_eq!(stack[0].get_type_offset(), 4);
        assert!(stack[0].is_leaf());
        assert_eq!(stack[0].get_varnode(&obank), hi);
        assert_eq!(stack[1].get_slot(), 1);
        assert_eq!(stack[1].get_type_offset(), 0);
        assert!(stack[1].is_leaf());
        assert_eq!(stack[1].get_varnode(&obank), lo);
    }

    /// `piece_is_leaf` returns true for a free (unwritten) Varnode: a free read
    /// is always a leaf of the CONCAT tree (C++ `PieceNode::isLeaf` `!isWritten()`
    /// arm, `op.cc:837`).
    #[test]
    fn piece_is_leaf_free_is_leaf() {
        let m = build_manager();
        let mut vbank = VarnodeBank::new(&m, 0).unwrap();
        let obank = PcodeOpBank::new();
        let root = vbank.create(8, ram(&m, 0x0), dt(8));
        let free = vbank.create(4, ram(&m, 0x0), dt(4));
        assert!(piece_is_leaf(&obank, &vbank, root, free, 0));
    }
}
