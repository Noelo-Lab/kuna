//! Instruction decoding and p-code generation, from
//! `decompiler/cpp/sleigh.{hh,cc}` and the parser portions of `context.{hh,cc}`.
//!
//! [`Sleigh`] combines specification state, a loader, context values and reusable
//! parser and p-code arenas. Parser nodes use indices into a state vector;
//! walkers retain the current node and breadcrumb path.
//!
//! Walkers implement the symbol and pattern-expression interfaces while
//! borrowing the symbol table. Constructor references identify the resolved
//! constructor without retaining mutable references into its table.
//!
//! Loaders, context state and caches use interior mutability so the translation
//! methods can take `&self`. Checked-out parser contexts use distinct storage,
//! including nested `inst_next2` and delay-slot decodes.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, RegisterLookup, VarnodeStorage};
use kuna_base::xml::DocumentStorage;

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::context::FixedHandle;
use crate::globalcontext::{ContextCache, ContextDatabase};
use crate::kuna_contextscope::DecodeContextScope;
use crate::kuna_operandpieces::{print_body_pieces, StructuredAssembly};
use crate::loadimage::{ImageBytes, LoadImage};
use crate::semantics::{ConstructTpl, OpTpl, PcodeBuilder, VField, VarnodeTpl};
use crate::sleighbase::{exact_register_name_from_xref, register_name_from_xref, SleighBase};
use crate::slghpatexpress::{PatternExpression, PatternExpressionContext};
use crate::slghsymbol::kuna_operandplan::{OperandPlan, OperandPlans};
use crate::slghsymbol::{
    ConstructorRef, OperandSymbol, SymbolKind, SymbolTable, SymbolType, SymbolWalker,
    SymbolWalkerChange,
};
use crate::translate::{
    storage_from_varnode_data, AssemblyEmit, ContextCommitRecord, PcodeEmit, Translate,
    TranslateBase, UniqueLayout,
};

#[path = "kuna_sparctail.rs"]
mod kuna_sparctail;
#[path = "kuna_issuetarget.rs"]
mod kuna_issuetarget;
#[path = "kuna_operandmask.rs"]
mod kuna_operandmask;

#[cfg(test)]
#[path = "sleigh/operand_tests.rs"]
mod operand_tests;

// ---------------------------------------------------------------------------
// ConstructState / ContextSet (context.hh/.cc)
// ---------------------------------------------------------------------------

/// C++ `ParserContext::MAX_DEPTH`.
const MAX_DEPTH: i32 = 32;
/// C++ `ParserContext::MAX_OPERAND`.
const MAX_OPERAND: i32 = 20;
/// C++ `ParserContext::MAX_INSTRUCTION_LEN`.
const MAX_INSTRUCTION_LEN: i32 = 16;
/// C++ `ParserContext::INITIAL_STATE_NUM`.
const INITIAL_STATE_NUM: i32 = 64;
/// C++ `ParserContext::STATE_GROWTH`.
const STATE_GROWTH: i32 = 64;
const PARSER_CONTEXT_POOL_CAPACITY: usize = 8;

/// C++ `ConstructState`: a node in the subconstructor tree.  Pointers become
/// arena indices into [`ParserContext::state`] (ADR 0001).
#[derive(Debug, Clone)]
struct ConstructState {
    /// The matched constructor (C++ `Constructor *ct`, null until resolved).
    ct: Option<ConstructorRef>,
    /// Resolved Varnode associated with the constructor (C++ `hand`).
    hand: FixedHandle,
    /// Linked child node indices in operand order.
    resolve: Vec<usize>,
    /// Parent node index (C++ `parent`).
    parent: Option<usize>,
    /// Length of this instantiation (C++ `length`).
    length: i32,
    /// Absolute offset from start of instruction (C++ `offset`).
    offset: u32,
}

impl ConstructState {
    /// C++ `ConstructState(int4 numOperands)`.
    fn with_operands(num_operands: usize) -> ConstructState {
        ConstructState {
            ct: None,
            hand: FixedHandle::default(),
            resolve: Vec::with_capacity(num_operands),
            parent: None,
            length: 0,
            offset: 0,
        }
    }

    fn reset(&mut self) {
        self.ct = None;
        self.hand = FixedHandle::default();
        self.resolve.clear();
        self.parent = None;
        self.length = 0;
        self.offset = 0;
    }
}

/// C++ `ContextSet`: a command for globally setting a SLEIGH context value.
#[derive(Debug, Clone)]
struct ContextSet {
    /// Symbol resolving to address where setting takes effect (symbol id).
    sym: u32,
    /// Index of the node at which context set was made (C++ `point`).
    point: usize,
    /// Index of the specific context word affected (C++ `num`).
    num: i32,
    /// Bits within word affected (C++ `mask`).
    mask: u32,
    /// New setting for bits (C++ `value`).
    value: u32,
    /// Does the new context flow from its set point (C++ `flow`).
    flow: bool,
}

// ---------------------------------------------------------------------------
// ParserContext (context.hh/.cc)
// ---------------------------------------------------------------------------

/// C++ `ParserContext::parse_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ParseState {
    /// Instruction has not been parsed at all.
    Uninitialized = 0,
    /// Instruction is parsed in preparation for disassembly.
    Disassembly = 1,
    /// Instruction is parsed in preparation for generating p-code.
    Pcode = 2,
}

/// A scalar operand or a constructor result, in the order each finishes.
/// Arena growth moves the root and all existing nodes by the same amount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HandleStep {
    from_root: usize,
    depth: i32,
    source: HandleSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandleSource {
    Symbol(u32),
    Expression(u32),
    Result(usize),
}

/// C++ `ParserContext`: context maintained while parsing a single instruction.
pub struct ParserContext {
    /// Overall state of the parse (C++ `parsestate`).
    parsestate: ParseState,
    /// Address space for constants (C++ `const_space`).
    const_space: Option<Rc<AddrSpace>>,
    /// Buffer of instruction bytes (C++ `buf[MAX_INSTRUCTION_LEN]`).
    buf: [u8; MAX_INSTRUCTION_LEN as usize],
    /// Local context words (C++ `context`/`contextsize`).
    context: Vec<u32>,
    /// Exclusive end of token reads in decode-time context assignments.
    context_end: Cell<i32>,
    /// Even an absent indexed encoding cannot be inferred from primary bytes.
    fetched: bool,
    /// Changes to SLEIGH context slated by this instruction (C++
    /// `contextcommit`).
    contextcommit: Vec<ContextSet>,
    /// Address of start of instruction (C++ `addr`).
    addr: Address,
    /// Address of next instruction (C++ `naddr`).
    naddr: Address,
    /// Address of instruction after next (C++ `n2addr`, mutable/lazy).
    n2addr: Address,
    /// For injections, address of the call being overridden (C++ `calladdr`).
    calladdr: Address,
    /// Available nodes for the constructor tree (C++ `state`).
    state: Vec<ConstructState>,
    /// Work to resolve after the end of the instruction is known.
    handle_steps: Vec<HandleStep>,
    /// Root node index of the constructor tree (C++ `base_state`).
    base_state: usize,
    /// Number of unallocated `ConstructState` nodes remaining (C++ `alloc`).
    alloc: i32,
    /// Delayslot depth (C++ `delayslot`).
    delayslot: i32,
    /// Whole instructions in the delay group (`delayslot_issues`).
    delayissues: u32,
}

impl ParserContext {
    /// C++ `ParserContext(ContextCache *ccache,Translate *trans)`.  The
    /// context size is taken from the engine's database; the const space and
    /// state arena are filled by `initialize`.
    fn new(contextsize: i32) -> ParserContext {
        ParserContext {
            parsestate: ParseState::Uninitialized,
            const_space: None,
            buf: [0u8; MAX_INSTRUCTION_LEN as usize],
            context: vec![0u32; contextsize.max(0) as usize],
            context_end: Cell::new(0),
            fetched: false,
            contextcommit: Vec::new(),
            addr: Address::new_invalid(),
            naddr: Address::new_invalid(),
            n2addr: Address::new_invalid(),
            calladdr: Address::new_invalid(),
            state: Vec::new(),
            handle_steps: Vec::new(),
            base_state: 0,
            alloc: 0,
            delayslot: 0,
            delayissues: 0,
        }
    }

    /// C++ `ParserContext::initialize`.
    fn initialize(&mut self, spc: Rc<AddrSpace>, maxstate: i32) {
        self.const_space = Some(spc);
        let n = maxstate as usize; // maxstate is a positive constant
        self.state = (0..n)
            .map(|_| ConstructState::with_operands(MAX_OPERAND as usize))
            .collect();
        self.base_state = n - 1;
    }

    fn reset(&mut self, contextsize: i32, spc: Rc<AddrSpace>, addr: Address) {
        self.parsestate = ParseState::Uninitialized;
        self.const_space = Some(spc);
        self.buf.fill(0);
        self.context.resize(contextsize.max(0) as usize, 0);
        self.context.fill(0);
        self.context_end.set(0);
        self.fetched = false;
        self.contextcommit.clear();
        self.set_addr(addr);
        self.naddr = Address::new_invalid();
        self.calladdr = Address::new_invalid();
        self.base_state = self.state.len() - 1;
        self.alloc = self.state.len() as i32 - 2;
        self.delayslot = 0;
        self.delayissues = 0;
        self.state[self.base_state].reset();
    }

    /// C++ `getBuffer` write target.
    fn get_buffer_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    /// C++ `getParserState`.
    pub fn get_parser_state(&self) -> ParseState {
        self.parsestate
    }

    /// C++ `setParserState`.
    fn set_parser_state(&mut self, st: ParseState) {
        self.parsestate = st;
    }

    /// C++ `setAddr` (resets the lazy `n2addr`).
    fn set_addr(&mut self, ad: Address) {
        self.addr = ad;
        self.n2addr = Address::new_invalid();
    }

    /// C++ `setNaddr`.
    fn set_naddr(&mut self, ad: Address) {
        self.naddr = ad;
    }

    /// C++ `getAddr`.
    pub fn get_addr(&self) -> &Address {
        &self.addr
    }

    /// C++ `getNaddr`.
    fn get_naddr(&self) -> &Address {
        &self.naddr
    }

    /// C++ `getCurSpace`.
    fn get_cur_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.addr.get_space().expect("instruction address has a space"))
    }

    /// C++ `getConstSpace`.
    fn get_const_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.const_space.as_ref().expect("ParserContext const space initialized"))
    }

    /// C++ `getLength`: `base_state->length`.
    pub fn get_length(&self) -> i32 {
        self.state[self.base_state].length
    }

    /// C++ `setDelaySlot`.
    fn set_delay_slot(&mut self, val: i32) {
        self.delayslot = val;
    }

    /// C++ `getDelaySlot`.
    pub fn get_delay_slot(&self) -> i32 {
        self.delayslot
    }

    /// The number of whole instructions this one takes as its delay slots.
    pub fn get_delay_issues(&self) -> u32 {
        self.delayissues
    }

    /// C++ `clearCommits`.
    fn clear_commits(&mut self) {
        self.contextcommit.clear();
    }

    /// C++ `setContextWord(int4 i,uintm val,uintm mask)`.
    fn set_context_word(&mut self, i: i32, val: u32, mask: u32) {
        let idx = i as usize; // i is a valid word index
        // C++: context[i] = (context[i]&(~mask))|(mask&val)
        self.context[idx] = (self.context[idx] & !mask) | (mask & val);
    }

    /// C++ `getInstructionBytes(int4 bytestart,int4 size,uint4 off)`.
    fn get_instruction_bytes(&self, bytestart: i32, size: i32, off: u32) -> KunaResult<u32> {
        // off += bytestart
        let off = off.wrapping_add(bytestart as u32); // C++ uint4 += int4
        // C++ `if (off >= MAX_INSTRUCTION_LEN)`: uint4 vs int4 (off >= 0)
        if off >= MAX_INSTRUCTION_LEN as u32 {
            return Err(KunaError::bad_data(format!(
                "Instruction is using more than {MAX_INSTRUCTION_LEN} bytes"
            )));
        }
        Ok(crate::kuna_instructionbytes::read_bytes(&self.buf, off as usize, size))
    }

    /// Read a token field for a context assignment. The parse may not consume
    /// these bytes, so note how far they reach (see [`Self::context_end`]).
    fn get_selector_bytes(&self, bytestart: i32, size: i32, off: u32) -> KunaResult<u32> {
        let end = i64::from(off) + i64::from(bytestart) + i64::from(size);
        if end > i64::from(MAX_INSTRUCTION_LEN) {
            return Err(KunaError::bad_data("Context token extends past the instruction buffer"));
        }
        self.context_end.set(self.context_end.get().max(end as i32));
        self.get_instruction_bytes(bytestart, size, off)
    }

    /// C++ `getInstructionBits(int4 startbit,int4 size,uint4 off)`.
    fn get_instruction_bits(&self, startbit: i32, size: i32, off: u32) -> KunaResult<u32> {
        // off += (startbit/8)
        let off = off.wrapping_add((startbit / 8) as u32);
        if off >= MAX_INSTRUCTION_LEN as u32 {
            return Err(KunaError::bad_data(format!(
                "Instruction is using more than {MAX_INSTRUCTION_LEN} bytes"
            )));
        }
        Ok(crate::kuna_instructionbytes::read_bits(
            &self.buf, off as usize, startbit % 8, size,
        ))
    }

    /// C++ `getContextBytes(int4 bytestart,int4 size)`.
    fn get_context_bytes(&self, bytestart: i32, size: i32) -> KunaResult<u32> {
        // sizeof(uintm) == 4
        let mut intstart = (bytestart / 4) as usize;
        let mut res = *self
            .context
            .get(intstart)
            .ok_or_else(|| KunaError::bad_data("context word out of range"))?;
        let byte_offset = bytestart % 4;
        let unused_bytes = 4 - size;
        // res <<= byteOffset*8; res >>= unusedBytes*8 (counts in [0,31] for
        // valid sizes; UB for size>4 -> x86 mask, ADR 0003)
        res = res.wrapping_shl((byte_offset * 8) as u32);
        res = res.wrapping_shr((unused_bytes * 8) as u32);
        let remaining = size - 4 + byte_offset;
        intstart += 1;
        if remaining > 0 && intstart < self.context.len() {
            let mut res2 = self.context[intstart];
            let unused = 4 - remaining;
            res2 = res2.wrapping_shr((unused * 8) as u32);
            res |= res2;
        }
        Ok(res)
    }

    /// C++ `getContextBits(int4 startbit,int4 size)`.
    fn get_context_bits(&self, startbit: i32, size: i32) -> KunaResult<u32> {
        let mut intstart = (startbit / 32) as usize;
        let mut res = *self
            .context
            .get(intstart)
            .ok_or_else(|| KunaError::bad_data("context word out of range"))?;
        let bit_offset = startbit % 32;
        let unused_bits = 32 - size;
        res = res.wrapping_shl(bit_offset as u32);
        res = res.wrapping_shr(unused_bits as u32);
        let remaining = size - 32 + bit_offset;
        intstart += 1;
        if remaining > 0 && intstart < self.context.len() {
            let mut res2 = self.context[intstart];
            let unused = 32 - remaining;
            res2 = res2.wrapping_shr(unused as u32);
            res |= res2;
        }
        Ok(res)
    }

    /// C++ `addCommit`.
    fn add_commit(&mut self, sym: u32, num: i32, mask: u32, flow: bool, point: usize) {
        let value = self.context[num as usize] & mask;
        self.contextcommit.push(ContextSet { sym, point, num, mask, value, flow });
    }

    /// C++ `expandState`: prepend `amount` new nodes.
    fn expand_state(&mut self, amount: i32) {
        let amount = amount.max(0) as usize;
        let mut newnodes: Vec<ConstructState> = (0..amount)
            .map(|_| ConstructState::with_operands(MAX_OPERAND as usize))
            .collect();
        // C++ `state.insert(state.begin(),amount,...)` shifts every existing
        // node up by `amount`; the parent/resolve/base_state indices must be
        // rebased.
        newnodes.append(&mut self.state);
        self.state = newnodes;
        for node in &mut self.state {
            if let Some(p) = node.parent {
                node.parent = Some(p + amount);
            }
            for child in &mut node.resolve {
                *child += amount;
            }
        }
        for commit in &mut self.contextcommit {
            commit.point += amount;
        }
        self.base_state += amount;
        self.alloc += amount as i32;
    }
}

// ---------------------------------------------------------------------------
// ParserWalker / ParserWalkerChange (context.hh/.cc)
// ---------------------------------------------------------------------------

/// Mutable walk state (C++ `ParserWalker::point/depth/breadcrumb`).  Split out
/// so the immutable `ParserWalker` and the mutating `ParserWalkerChange`
/// share one cursor representation.
#[derive(Debug, Clone)]
struct WalkCursor {
    /// Current node index (C++ `point`, `None` = null/end of walk).
    point: Option<usize>,
    /// Depth of the current node (C++ `depth`).
    depth: i32,
    /// Path of operands from root (C++ `breadcrumb[MAX_DEPTH]`).
    breadcrumb: [i32; (MAX_DEPTH + 1) as usize],
}

impl WalkCursor {
    fn new() -> WalkCursor {
        WalkCursor { point: None, depth: 0, breadcrumb: [0; (MAX_DEPTH + 1) as usize] }
    }
}

/// C++ `ParserWalker`: a read-only walk over the constructor tree, plus the
/// `SymbolWalker`/`PatternExpressionContext` boundary implementations.  Borrows
/// the [`ParserContext`], the [`SymbolTable`], and the [`Sleigh`] engine (the
/// last only for `inst_next2` length computation).
struct ParserWalker<'a> {
    ctx: &'a ParserContext,
    cross: Option<&'a ParserContext>,
    table: &'a SymbolTable,
    engine: &'a Sleigh,
    // Read-only users borrow the current position. Navigation detaches before
    // changing a cursor shared with the parser or builder.
    cur: Cow<'a, WalkCursor>,
}

impl<'a> ParserWalker<'a> {
    /// C++ `ParserWalker(const ParserContext *c)`.
    fn new(ctx: &'a ParserContext, table: &'a SymbolTable, engine: &'a Sleigh) -> ParserWalker<'a> {
        ParserWalker { ctx, cross: None, table, engine, cur: Cow::Owned(WalkCursor::new()) }
    }

    /// C++ `baseState`.
    fn base_state(&mut self) {
        let cur = self.cur.to_mut();
        cur.point = Some(self.ctx.base_state);
        cur.depth = 0;
        cur.breadcrumb[0] = 0;
    }

    /// Current point index (panics on null — C++ would deref a null pointer).
    fn point(&self) -> usize {
        self.cur.point.expect("ParserWalker: point is null (C++ UB)")
    }

    /// C++ `pushOperand(int4 i)`.
    fn push_operand_inner(&mut self, i: i32) -> KunaResult<()> {
        if self.cur.depth > MAX_DEPTH - 2 {
            return Err(KunaError::lowlevel("SLEIGH exceeded maximum parse depth"));
        }
        let cur = self.cur.to_mut();
        cur.breadcrumb[cur.depth as usize] = i + 1;
        cur.depth += 1;
        let point = cur.point.expect("ParserWalker: point is null (C++ UB)");
        let node = &self.ctx.state[point];
        cur.point = node.resolve.get(i as usize).copied();
        cur.breadcrumb[cur.depth as usize] = 0;
        Ok(())
    }

    /// C++ `popOperand`.
    fn pop_operand_inner(&mut self) {
        let parent = self.ctx.state[self.point()].parent;
        let cur = self.cur.to_mut();
        cur.point = parent;
        cur.depth -= 1;
    }

    /// C++ `getConstructor`: identify the current node's constructor.
    fn get_constructor_inner(&self) -> KunaResult<ConstructorRef> {
        self.ctx.state[self.point()]
            .ct
            .ok_or_else(|| KunaError::sleigh("ParserWalker: no constructor at current node"))
    }

    /// C++ `getFixedHandle(int4 i)`: handle of child operand `i`.
    fn get_fixed_handle_inner(&self, i: i32) -> KunaResult<FixedHandle> {
        self.borrow_fixed_handle_inner(i).cloned()
    }

    fn borrow_fixed_handle_inner(&self, i: i32) -> KunaResult<&FixedHandle> {
        let pt = &self.ctx.state[self.point()];
        let child = pt.resolve.get(i as usize).copied()
            .ok_or_else(|| KunaError::sleigh("ParserWalker: operand not resolved"))?;
        Ok(&self.ctx.state[child].hand)
    }

    /// The active context for the address-fetching accessors (C++ uses the
    /// cross context if present, else the main one).
    fn addr_ctx(&self) -> &ParserContext {
        self.cross.unwrap_or(self.ctx)
    }

    /// C++ `setOutOfBandState`: the state an expression of `ct`'s operand
    /// `index` is evaluated in.  When `ct` is not on the current walk the
    /// current node's offset stands in and no resolved operands are known.
    fn out_of_band(&self, ct: ConstructorRef, index: i32, op: &OperandSymbol) -> KunaResult<OobState> {
        self.out_of_band_offset(ct, index, op.get_offset_base(), op.get_relative_offset())
    }

    fn out_of_band_offset(
        &self, ct: ConstructorRef, index: i32, offset_base: i32, relative_offset: u32,
    ) -> KunaResult<OobState> {
        let mut pt = self.point();
        let mut curdepth = self.cur.depth;
        while self.ctx.state[pt].ct != Some(ct) {
            if curdepth <= 0 {
                return Ok(OobState { ct, offset: self.ctx.state[self.point()].offset, node: None });
            }
            curdepth -= 1;
            pt = self.ctx.state[pt]
                .parent
                .ok_or_else(|| KunaError::sleigh("out-of-band: null parent"))?;
        }
        let offset = operand_offset(
            self.ctx, self.ctx.state[pt].offset, Some(pt), offset_base, relative_offset, index,
        )?;
        Ok(OobState { ct, offset, node: Some(pt) })
    }

    /// The value of an operand; `CONTEXT` as in [`OobWalker`].
    fn operand_value_for<const CONTEXT: bool>(&self, index: i32, table_id: u32, ct_id: u32) -> KunaResult<i64> {
        let ct = ConstructorRef { table_id, ct_id };
        if let Some(plan) = self.engine.primitive_operand(self.table, ct, index) {
            let state = self.out_of_band_offset(ct, index, -1, plan.relative_offset)?;
            return plan.get_value(&OobWalker::<CONTEXT> {
                ctx: self.ctx, cross: self.cross, engine: self.engine,
                table: self.table, state, depth: 1,
            });
        }
        let op = operand_symbol(self.table, ct, index)?;
        let Some(patexp) = operand_expression(self.table, op)? else { return Ok(0) };
        let state = self.out_of_band(ct, index, op)?;
        patexp.get_value(&OobWalker::<CONTEXT> {
            ctx: self.ctx,
            cross: self.cross,
            engine: self.engine,
            table: self.table,
            state,
            depth: 1,
        })
    }
}

/// C++ `setOutOfBandState`'s `tempstate`: the constructor an out-of-band
/// walker stands at, its simulated offset, and the tree node holding that
/// constructor's resolved operands.
#[derive(Debug, Clone, Copy)]
struct OobState {
    ct: ConstructorRef,
    offset: u32,
    node: Option<usize>,
}

/// Operand `index` of constructor `ct`.
fn operand_symbol(table: &SymbolTable, ct: ConstructorRef, index: i32) -> KunaResult<&OperandSymbol> {
    let id = table.get_constructor(ct)?.get_operand(index)?;
    let sym = table
        .find_symbol_by_id(id)
        .ok_or_else(|| KunaError::sleigh("operand_value: operand symbol undefined"))?;
    match sym.kind() {
        SymbolKind::Operand(op) => Ok(op),
        _ => Err(KunaError::sleigh("operand_value: not an operand symbol")),
    }
}

/// C++ `OperandValue::getValue`'s expression: the operand's defining
/// expression, else its defining symbol's, else `None` (value 0).
fn operand_expression<'t>(
    table: &'t SymbolTable,
    op: &'t OperandSymbol,
) -> KunaResult<Option<Cow<'t, PatternExpression>>> {
    if let Some(pe) = op.get_defining_expression() {
        return Ok(Some(Cow::Borrowed(pe)));
    }
    let Some(defid) = op.get_defining_symbol() else { return Ok(None) };
    let defsym = table
        .find_symbol_by_id(defid)
        .ok_or_else(|| KunaError::sleigh("operand_value: defining symbol undefined"))?;
    Ok(defsym.get_pattern_expression()?.map(Cow::Owned))
}

/// C++ `setOutOfBandState`'s offset: a constructor-relative operand adds its
/// relative offset to `base`; any other reads its resolved child of `node`.
fn operand_offset(
    ctx: &ParserContext,
    base: u32,
    node: Option<usize>,
    offset_base: i32,
    relative_offset: u32,
    index: i32,
) -> KunaResult<u32> {
    if offset_base < 0 {
        return Ok(base.wrapping_add(relative_offset));
    }
    node.and_then(|n| ctx.state.get(n))
        .and_then(|n| n.resolve.get(index as usize).copied())
        .and_then(|child| ctx.state.get(child))
        .map(|child| child.offset)
        .ok_or_else(|| KunaError::sleigh("out-of-band: operand not resolved"))
}

impl PatternExpressionContext for ParserWalker<'_> {
    fn get_instruction_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        let off = self.ctx.state[self.point()].offset;
        self.ctx.get_instruction_bytes(byteoff, numbytes, off)
    }
    fn get_context_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        self.ctx.get_context_bytes(byteoff, numbytes)
    }
    fn get_addr(&self) -> Address {
        self.addr_ctx().get_addr().clone()
    }
    fn get_naddr(&self) -> Address {
        self.addr_ctx().get_naddr().clone()
    }
    fn get_n2addr(&self) -> KunaResult<Address> {
        self.engine.compute_n2addr(self.addr_ctx())
    }
    fn operand_value(&self, index: i32, table_id: u32, ct_id: u32) -> KunaResult<i64> {
        self.operand_value_for::<false>(index, table_id, ct_id)
    }
}

impl SymbolWalker for ParserWalker<'_> {
    fn push_operand(&mut self, i: i32) -> KunaResult<()> {
        self.push_operand_inner(i)
    }
    fn pop_operand(&mut self) -> KunaResult<()> {
        self.pop_operand_inner();
        Ok(())
    }
    fn get_constructor(&self) -> KunaResult<ConstructorRef> {
        self.get_constructor_inner()
    }
    fn get_fixed_handle(&self, i: i32) -> KunaResult<FixedHandle> {
        self.get_fixed_handle_inner(i)
    }
    fn borrow_fixed_handle(&self, i: i32) -> KunaResult<Cow<'_, FixedHandle>> {
        self.borrow_fixed_handle_inner(i).map(Cow::Borrowed)
    }
    fn get_const_space(&self) -> Rc<AddrSpace> {
        self.ctx.get_const_space()
    }
    fn get_cur_space(&self) -> Rc<AddrSpace> {
        self.addr_ctx().get_cur_space()
    }
    fn get_dest_addr(&self) -> KunaResult<Address> {
        Ok(self.addr_ctx().calladdr.clone())
    }
    fn get_ref_addr(&self) -> KunaResult<Address> {
        Ok(self.addr_ctx().calladdr.clone())
    }
    fn get_instruction_bits(&self, startbit: i32, size: i32) -> KunaResult<u32> {
        let off = self.ctx.state[self.point()].offset;
        self.ctx.get_instruction_bits(startbit, size, off)
    }
    fn get_context_bits(&self, startbit: i32, size: i32) -> KunaResult<u32> {
        self.ctx.get_context_bits(startbit, size)
    }
}

/// C++ `ParserWalkerChange`: a `ParserWalker` that can modify the tree as the
/// instruction is parsed (`Sleigh::resolve`).  Holds the [`ParserContext`]
/// mutably; reads share the immutable `ParserWalker` body via [`ParserWalkerChange::as_reader`].
struct ParserWalkerChange<'a> {
    ctx: &'a mut ParserContext,
    image: Option<&'a dyn ImageBytes>,
    table: &'a SymbolTable,
    engine: &'a Sleigh,
    cur: WalkCursor,
}

impl<'a> ParserWalkerChange<'a> {
    fn new(
        ctx: &'a mut ParserContext,
        table: &'a SymbolTable,
        engine: &'a Sleigh,
    ) -> ParserWalkerChange<'a> {
        ParserWalkerChange { ctx, table, engine, image: None, cur: WalkCursor::new() }
    }

    /// Read-only context view; navigation detaches from the current cursor.
    fn as_reader(&self) -> ParserWalker<'_> {
        ParserWalker {
            ctx: self.ctx,
            cross: None,
            table: self.table,
            engine: self.engine,
            cur: Cow::Borrowed(&self.cur),
        }
    }

    fn point(&self) -> usize {
        self.cur.point.expect("ParserWalkerChange: null point (C++ UB)")
    }

    /// C++ `baseState`.
    fn base_state(&mut self) {
        self.cur.point = Some(self.ctx.base_state);
        self.cur.depth = 0;
        self.cur.breadcrumb[0] = 0;
    }

    fn is_state(&self) -> bool {
        self.cur.point.is_some()
    }

    /// C++ `getConstructor`.
    fn get_constructor(&self) -> KunaResult<ConstructorRef> {
        self.ctx.state[self.point()]
            .ct
            .ok_or_else(|| KunaError::sleigh("no constructor at current node"))
    }

    /// C++ `getOperand`.
    fn get_operand(&self) -> i32 {
        self.cur.breadcrumb[self.cur.depth as usize]
    }

    /// C++ `ParserWalker::getOffset(int4 i)`.
    fn get_offset(&self, i: i32) -> u32 {
        let pt = &self.ctx.state[self.point()];
        if i < 0 {
            pt.offset
        } else {
            let op_idx = pt.resolve.get(i as usize).copied().expect("operand resolved (C++ deref)");
            let op = &self.ctx.state[op_idx];
            op.offset.wrapping_add(op.length as u32)
        }
    }

    /// C++ `ParserWalkerChange::setOffset`.
    fn set_offset(&mut self, off: u32) {
        let p = self.point();
        self.ctx.state[p].offset = off;
    }

    /// C++ `ParserWalkerChange::setConstructor`.
    fn set_constructor(&mut self, c: ConstructorRef) {
        let p = self.point();
        self.ctx.state[p].ct = Some(c);
    }

    /// C++ `ParserWalkerChange::setCurrentLength`.
    fn set_current_length(&mut self, len: i32) {
        let p = self.point();
        self.ctx.state[p].length = len;
    }

    /// C++ `pushOperand`.
    fn push_operand(&mut self, i: i32) -> KunaResult<()> {
        if self.cur.depth > MAX_DEPTH - 2 {
            return Err(KunaError::lowlevel("SLEIGH exceeded maximum parse depth"));
        }
        let parent = self.point(); // point->resolve[i] read with the OLD point
        let child = self.ctx.state[parent].resolve.get(i as usize).copied();
        self.cur.breadcrumb[self.cur.depth as usize] = i + 1;
        self.cur.depth += 1;
        self.cur.point = child;
        self.cur.breadcrumb[self.cur.depth as usize] = 0;
        Ok(())
    }

    /// C++ `popOperand`.
    fn pop_operand(&mut self) {
        let parent = self.ctx.state[self.point()].parent;
        self.cur.point = parent;
        self.cur.depth -= 1;
    }

    /// C++ `ParserContext::deallocateState`.
    fn deallocate_state(&mut self) {
        // alloc = state.size() - 2
        self.ctx.alloc = self.ctx.state.len() as i32 - 2;
        self.base_state();
    }

    /// C++ `ParserContext::allocateOperand`.
    fn allocate_operand(&mut self, i: i32) -> KunaResult<()> {
        if i >= MAX_OPERAND {
            return Err(KunaError::lowlevel("SLEIGH parser out of state space"));
        }
        if self.ctx.alloc < 0 {
            // The arena rebases its node references; the live cursor is outside
            // that storage and needs the same shift.
            let before = self.ctx.state.len();
            self.ctx.expand_state(STATE_GROWTH);
            let amount = self.ctx.state.len() - before;
            if let Some(p) = self.cur.point {
                self.cur.point = Some(p + amount);
            }
        }
        let opstate = self.ctx.alloc as usize;
        self.ctx.alloc -= 1;
        let parent = self.point();
        self.ctx.state[opstate].reset();
        self.ctx.state[opstate].parent = Some(parent);
        debug_assert_eq!(self.ctx.state[parent].resolve.len(), i as usize);
        self.ctx.state[parent].resolve.push(opstate);
        if self.cur.depth > MAX_DEPTH - 2 {
            return Err(KunaError::lowlevel("SLEIGH exceeded maximum parse depth"));
        }
        self.cur.breadcrumb[self.cur.depth as usize] += 1;
        self.cur.depth += 1;
        self.cur.point = Some(opstate);
        self.cur.breadcrumb[self.cur.depth as usize] = 0;
        Ok(())
    }

    fn defer_handle(&mut self, source: HandleSource) {
        self.ctx.handle_steps.push(HandleStep {
            from_root: self.ctx.base_state - self.point(),
            depth: self.cur.depth,
            source,
        });
    }

    /// C++ `ParserWalkerChange::calcCurrentLength`.
    fn calc_current_length(&mut self, length: i32, numopers: i32) {
        let p = self.point();
        let mut length = length + self.ctx.state[p].offset as i32; // C++ length += point->offset
        for i in 0..numopers {
            let sub = self.ctx.state[p].resolve.get(i as usize).copied().expect("operand resolved");
            let sublength = self.ctx.state[sub].length + self.ctx.state[sub].offset as i32;
            if sublength > length {
                length = sublength;
            }
        }
        self.ctx.state[p].length = length - self.ctx.state[p].offset as i32;
    }
}


/// Pattern-expression walker standing at an [`OobState`] (C++ the walker
/// `setOutOfBandState` builds).  Context and flow addresses still come from
/// the checked-out parser context.
///
/// `CONTEXT` marks an expression that sets context during the parse. Every
/// token it reads, at any operand depth, then counts as a selector.
struct OobWalker<'a, const CONTEXT: bool> {
    ctx: &'a ParserContext,
    cross: Option<&'a ParserContext>,
    engine: &'a Sleigh,
    table: &'a SymbolTable,
    state: OobState,
    depth: i32,
}

impl<const CONTEXT: bool> PatternExpressionContext for OobWalker<'_, CONTEXT> {
    fn get_instruction_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        if CONTEXT {
            return self.ctx.get_selector_bytes(byteoff, numbytes, self.state.offset);
        }
        self.ctx.get_instruction_bytes(byteoff, numbytes, self.state.offset)
    }
    fn get_context_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        self.ctx.get_context_bytes(byteoff, numbytes)
    }
    fn get_addr(&self) -> Address {
        self.cross.unwrap_or(self.ctx).get_addr().clone()
    }
    fn get_naddr(&self) -> Address {
        self.cross.unwrap_or(self.ctx).get_naddr().clone()
    }
    fn get_n2addr(&self) -> KunaResult<Address> {
        self.engine.compute_n2addr(self.cross.unwrap_or(self.ctx))
    }
    /// An operand named in another operand's expression.  As in C++, a
    /// constructor-relative operand is offset from the simulated state; a
    /// resolved operand is read from the real tree node, where C++ would index
    /// the empty temporary state.  A foreign constructor or a chain deeper
    /// than `MAX_DEPTH` is a decode error.
    fn operand_value(&self, index: i32, table_id: u32, ct_id: u32) -> KunaResult<i64> {
        if self.depth >= MAX_DEPTH {
            return Err(KunaError::sleigh("SLEIGH exceeded maximum operand expression depth"));
        }
        let ct = ConstructorRef { table_id, ct_id };
        if let Some(plan) = self.engine.primitive_operand(self.table, ct, index) {
            if ct != self.state.ct {
                return Err(KunaError::sleigh("out-of-band: operand constructor outside current context"));
            }
            return plan.get_value(&OobWalker {
                state: OobState {
                    offset: self.state.offset.wrapping_add(plan.relative_offset), ..self.state
                },
                depth: self.depth + 1, ..*self
            });
        }
        let op = operand_symbol(self.table, ct, index)?;
        let Some(patexp) = operand_expression(self.table, op)? else { return Ok(0) };
        if ct != self.state.ct {
            return Err(KunaError::sleigh("out-of-band: operand constructor outside current context"));
        }
        let offset = operand_offset(
            self.ctx, self.state.offset, self.state.node,
            op.get_offset_base(), op.get_relative_offset(), index,
        )?;
        patexp.get_value(&OobWalker {
            state: OobState { offset, ..self.state },
            depth: self.depth + 1,
            ..*self
        })
    }
}

// ---------------------------------------------------------------------------
// PcodeCacher (sleigh.hh/.cc)
// ---------------------------------------------------------------------------

/// C++ `RelativeRecord`: a varnode holding a relative branch offset plus the
/// absolute index of the instruction containing it.  The varnode pointer is an
/// index into [`PcodeCacher::pool`].
#[derive(Debug, Clone)]
struct RelativeRecord {
    /// Pool index of the varnode holding the relative offset (C++ `dataptr`).
    dataptr: usize,
    /// Absolute index of the next instruction (C++ `calling_index`).
    calling_index: usize,
}

/// C++ `PcodeData`: raw data for one emitted p-code op.  The C++ `VarnodeData *`
/// pointers become indices into [`PcodeCacher::pool`].
#[derive(Debug, Clone)]
struct PcodeData {
    /// Output varnode pool index (C++ `outvar`, `None` = null).
    outvar: Option<usize>,
    /// Input varnode array start pool index (C++ `invar`, `None` = null).
    invar: Option<usize>,
    /// Op code (C++ `opc`).
    opc: OpCode,
    /// Number of input varnodes (C++ `isize`).
    isize: i32,
}

/// C++ `PcodeCacher`: a pool of `VarnodeData` plus the issued p-code ops for
/// one instruction.  The C++ raw-pointer pool becomes a `Vec<VarnodeData>`
/// (pool) indexed by op input/output (ADR 0001); growth never invalidates
/// indices.
#[derive(Default)]
struct PcodeCacher {
    /// The pool of VarnodeData objects (C++ `poolstart..endpool`).
    pool: Vec<VarnodeData>,
    /// Issued p-code ops (C++ `issued`).
    issued: Vec<PcodeData>,
    /// References to labels (C++ `label_refs`).
    label_refs: Vec<RelativeRecord>,
    /// Locations of labels (C++ `labels`).
    labels: Vec<u64>,
}

impl PcodeCacher {
    /// C++ `PcodeCacher()`.
    fn new() -> PcodeCacher {
        Self::default()
    }


    /// C++ `allocateVarnodes(uint4 size)`: returns the pool index of the first
    /// of `size` freshly allocated VarnodeData (indices are stable).
    fn allocate_varnodes(&mut self, size: u32) -> usize {
        let start = self.pool.len();
        self.pool.extend(std::iter::repeat_with(VarnodeData::default).take(size as usize));
        start
    }

    /// C++ `addLabelRef`.
    fn add_label_ref(&mut self, ptr: usize) {
        self.label_refs.push(RelativeRecord { dataptr: ptr, calling_index: self.issued.len() });
    }

    /// C++ `addLabel(uint4 id)`.
    fn add_label(&mut self, id: u32) {
        while self.labels.len() as u64 <= u64::from(id) {
            self.labels.push(0x0badbeef);
        }
        self.labels[id as usize] = self.issued.len() as u64;
    }

    /// C++ `clear`: reset the cache so all objects are unallocated, keeping the
    /// allocations. The engine parks one cacher on the [`Sleigh`] and clears it
    /// between instructions, exactly as the C++ single instance does.
    fn clear(&mut self) {
        self.pool.clear();
        self.issued.clear();
        self.label_refs.clear();
        self.labels.clear();
    }

    /// C++ `resolveRelatives`.
    fn resolve_relatives(&mut self) -> KunaResult<()> {
        for rec in &self.label_refs {
            let varnode = &mut self.pool[rec.dataptr];
            let id = varnode.offset;
            if id >= self.labels.len() as u64 || self.labels[id as usize] == 0x0badbeef {
                return Err(KunaError::lowlevel("Reference to non-existant sleigh label"));
            }
            let offset = self.labels[id as usize].wrapping_sub(rec.calling_index as u64);
            varnode.offset = offset & calc_mask(varnode.size as i32);
        }
        Ok(())
    }

    /// C++ `emit`: pass borrowed pool slices to the emitter.
    fn emit(&self, addr: &Address, emt: &mut dyn PcodeEmit) {
        for op in &self.issued {
            let outvar = op.outvar.map(|i| &self.pool[i]);
            let invars: &[VarnodeData] = match op.invar {
                Some(base) => &self.pool[base..base + op.isize as usize],
                None => &[],
            };
            emt.dump(addr, op.opc, outvar, invars);
        }
    }
}

struct ParserContextGuard {
    context: Option<Box<ParserContext>>,
    pool: Rc<RefCell<Vec<Box<ParserContext>>>>,
}

impl Deref for ParserContextGuard {
    type Target = ParserContext;

    fn deref(&self) -> &ParserContext {
        self.context.as_deref().expect("parser context guard is live")
    }
}

impl DerefMut for ParserContextGuard {
    fn deref_mut(&mut self) -> &mut ParserContext {
        self.context.as_deref_mut().expect("parser context guard is live")
    }
}

impl Drop for ParserContextGuard {
    fn drop(&mut self) {
        if let Some(context) = self.context.take() {
            let mut pool = self.pool.borrow_mut();
            if pool.len() < PARSER_CONTEXT_POOL_CAPACITY {
                pool.push(context);
            }
        }
    }
}

/// Context writes of one delay group. Unless committed, they are undone along
/// with the record of them, so a rejected group leaves no decode state behind.
struct IssueCommits<'a> {
    scope: Option<DecodeContextScope<'a>>,
    records: &'a RefCell<Vec<ContextCommitRecord>>,
}

impl<'a> IssueCommits<'a> {
    fn apply(&mut self, engine: &'a Sleigh, ctx: &ParserContext) -> KunaResult<()> {
        if ctx.contextcommit.is_empty() {
            return Ok(());
        }
        self.scope.get_or_insert_with(|| DecodeContextScope::new(&engine.context_db, &engine.cache));
        engine.apply_commits(ctx)
    }
    fn commit(mut self) {
        if let Some(scope) = self.scope.take() {
            scope.commit();
        }
    }
}

impl Drop for IssueCommits<'_> {
    fn drop(&mut self) {
        if self.scope.take().is_some() {
            self.records.borrow_mut().clear();
        }
    }
}

// ---------------------------------------------------------------------------
// SleighBuilder (sleigh.hh/.cc)
// ---------------------------------------------------------------------------

/// A parser context fully resolved to `pcode` state, paired with its address.
/// Delay slots are resolved up front. CROSSBUILD targets join the same set
/// when the builder encounters their address.
struct ResolvedCtx {
    addr: Address,
    ctx: ParserContextGuard,
}

/// C++ `SleighBuilder : PcodeBuilder`: walks the parse tree and prepares data
/// for final p-code emission (through the `PcodeCacher`).
struct SleighBuilder<'a> {
    only_direct_calls: bool,
    /// C++ `PcodeBuilder::labelbase`.
    labelbase: u32,
    /// C++ `PcodeBuilder::labelcount`.
    labelcount: u32,
    /// The walk cursor (C++ `ParserWalker *walker` position).
    cur: WalkCursor,
    /// Index into `contexts` of the context the walker currently points into.
    cur_ctx: usize,
    /// Index of the "cross" context for a crossbuild walk (`None` normally).
    cross_ctx: Option<usize>,
    /// First unconsumed instruction of a counted group.
    next_slot: usize,
    /// End of the delay slots in `contexts`; CROSSBUILD targets are added after them.
    slot_end: usize,
    /// All resolved contexts (index 0 is the main instruction).
    contexts: &'a mut Vec<ResolvedCtx>,
    image: Option<&'a dyn ImageBytes>,
    /// Symbol table (read-only navigation).
    table: &'a SymbolTable,
    /// ConstructTpl store (template lookups during build).
    templates: &'a [ConstructTpl],
    /// The engine (n2addr length lookups).
    engine: &'a Sleigh,
    const_space: Rc<AddrSpace>,
    uniq_space: Rc<AddrSpace>,
    uniquemask: u32,
    uniqueoffset: u64,
    cache: &'a mut PcodeCacher,
}

impl<'a> SleighBuilder<'a> {
    /// A read-only walker positioned at the builder's current cursor.
    fn walker(&self) -> ParserWalker<'_> {
        ParserWalker {
            ctx: &self.contexts[self.cur_ctx].ctx,
            cross: self.cross_ctx.map(|i| &*self.contexts[i].ctx),
            table: self.table,
            engine: self.engine,
            cur: Cow::Borrowed(&self.cur),
        }
    }

    /// The constructor template referenced by a handle (C++ `getTempl`).
    fn templ(&self, handle: usize) -> &'a ConstructTpl {
        &self.templates[handle]
    }

    /// C++ `SleighBuilder::setUniqueOffset`.
    fn set_unique_offset(&mut self, addr: &Address) {
        self.uniqueoffset = (addr.get_offset() & u64::from(self.uniquemask)) << 8;
    }

    /// C++ `SleighBuilder::generateLocation`, resolved into pool slot `slot`.
    /// Returns whether the operand is dynamic. Fill the slot directly to
    /// avoid copying a temporary varnode for every operand.
    fn generate_location(&mut self, vntpl: &VarnodeTpl, slot: usize) -> KunaResult<bool> {
        let (dynamic, space, size, raw) = crate::kuna_handleview::location(vntpl, &self.walker())?;
        let offset = if Rc::ptr_eq(&space, &self.const_space) {
            raw & calc_mask(size as i32)
        } else if Rc::ptr_eq(&space, &self.uniq_space) {
            raw | self.uniqueoffset
        } else {
            space.wrap_offset(raw)
        };
        let vn = &mut self.cache.pool[slot];
        vn.space = Some(space);
        vn.offset = offset;
        vn.size = size;
        Ok(dynamic)
    }

    /// C++ `SleighBuilder::generatePointer`.
    fn generate_pointer(
        &self,
        vntpl: &VarnodeTpl,
        vn: &mut VarnodeData,
    ) -> KunaResult<Rc<AddrSpace>> {
        let walker = self.walker();
        let hand = walker.borrow_fixed_handle(vntpl.get_offset().get_handle_index())?;
        let space = hand
            .offset_space
            .clone()
            .ok_or_else(|| KunaError::sleigh("generatePointer: null offset space"))?;
        vn.size = hand.offset_size;
        if Rc::ptr_eq(&space, &self.const_space) {
            vn.offset = hand.offset_offset & calc_mask(vn.size as i32);
        } else if Rc::ptr_eq(&space, &self.uniq_space) {
            vn.offset = hand.offset_offset | self.uniqueoffset;
        } else {
            vn.offset = space.wrap_offset(hand.offset_offset);
        }
        vn.space = Some(space);
        crate::kuna_handleview::export_space(hand)
            .ok_or_else(|| KunaError::sleigh("generatePointer: null pointed-to space"))
    }

    /// C++ `SleighBuilder::generatePointerAdd`.
    fn generate_pointer_add(&mut self, op_idx: usize, vntpl: &VarnodeTpl) -> KunaResult<()> {
        let offset_plus = vntpl.get_offset().get_real() & 0xffff;
        if offset_plus == 0 {
            return Ok(());
        }
        let nextop_idx = self.cache.issued.len();
        self.cache.issued.push(self.cache.issued[op_idx].clone());
        self.cache.issued[op_idx].isize = 2;
        self.cache.issued[op_idx].opc = OpCode::CPUI_INT_ADD;
        let newparams = self.cache.allocate_varnodes(2);
        self.cache.issued[op_idx].invar = Some(newparams);
        let nextop_invar = self.cache.issued[nextop_idx]
            .invar
            .expect("nextop has inputs (copied from op)");
        self.cache.pool[newparams] = self.cache.pool[nextop_invar + 1].clone();
        let p0_size = self.cache.pool[newparams].size;
        self.cache.pool[newparams + 1].space = Some(Rc::clone(&self.const_space));
        self.cache.pool[newparams + 1].offset = offset_plus;
        self.cache.pool[newparams + 1].size = p0_size;
        // outvar becomes the original op's input slot 1
        self.cache.issued[op_idx].outvar = Some(nextop_invar + 1);
        let ea = self.engine.get_unique_start(UniqueLayout::RUNTIME_BITRANGE_EA);
        self.cache.pool[nextop_invar + 1].space = Some(Rc::clone(&self.uniq_space));
        self.cache.pool[nextop_invar + 1].offset = u64::from(ea);
        Ok(())
    }

    /// C++ `SleighBuilder::buildEmpty`.
    fn build_empty(&mut self, ct: ConstructorRef, secnum: i32) -> KunaResult<()> {
        let numops = self.table.get_constructor(ct)?.get_num_operands();
        for i in 0..numops {
            let opid = self.table.get_constructor(ct)?.get_operand(i)?;
            let opsym = self
                .table
                .find_symbol_by_id(opid)
                .ok_or_else(|| KunaError::sleigh("buildEmpty: operand undefined"))?;
            let SymbolKind::Operand(op) = opsym.kind() else { continue };
            let defsym = match op.get_defining_symbol() {
                Some(d) => d,
                None => continue,
            };
            let defsym_obj = self
                .table
                .find_symbol_by_id(defsym)
                .ok_or_else(|| KunaError::sleigh("buildEmpty: defining symbol undefined"))?;
            if defsym_obj.get_type() != SymbolType::Subtable {
                continue;
            }
            self.push_operand(i)?;
            let cur_ct = self.walker().get_constructor_inner()?;
            let construct = self.table.get_constructor(cur_ct)?.get_named_templ(secnum);
            match construct {
                None => self.build_empty(cur_ct, secnum)?,
                Some(handle) => {
                    let tpl = self.templ(handle);
                    self.build(Some(tpl), secnum)?
                }
            }
            self.pop_operand();
        }
        Ok(())
    }

    /// C++ `pushOperand` on the builder's walker.
    fn push_operand(&mut self, i: i32) -> KunaResult<()> {
        if self.cur.depth > MAX_DEPTH - 2 {
            return Err(KunaError::lowlevel("SLEIGH exceeded maximum parse depth"));
        }
        let parent = self.cur.point.expect("push: null point");
        let child = self.contexts[self.cur_ctx].ctx.state[parent].resolve.get(i as usize).copied();
        self.cur.breadcrumb[self.cur.depth as usize] = i + 1;
        self.cur.depth += 1;
        self.cur.point = child;
        self.cur.breadcrumb[self.cur.depth as usize] = 0;
        Ok(())
    }

    /// C++ `popOperand` on the builder's walker.
    fn pop_operand(&mut self) {
        let p = self.cur.point.expect("pop: null point");
        self.cur.point = self.contexts[self.cur_ctx].ctx.state[p].parent;
        self.cur.depth -= 1;
    }
}


impl PcodeBuilder for SleighBuilder<'_> {
    fn get_label_base(&self) -> u32 {
        self.labelbase
    }
    fn set_label_base(&mut self, val: u32) {
        self.labelbase = val;
    }
    fn get_label_count(&self) -> u32 {
        self.labelcount
    }
    fn set_label_count(&mut self, val: u32) {
        self.labelcount = val;
    }

    /// C++ `SleighBuilder::dump(OpTpl *op)`.
    fn dump(&mut self, op: &OpTpl) -> KunaResult<()> {
        if self.only_direct_calls && op.fixed_non_call() {
            return Ok(());
        }
        let isize = op.num_input();
        let invars = self.cache.allocate_varnodes(isize as u32);
        for i in 0..isize {
            let vn = op.get_in(i);
            let slot = invars + i as usize;
            if self.generate_location(vn, slot)? {
                let loadvars = self.cache.allocate_varnodes(2);
                let load_op = self.cache.issued.len();
                self.cache.issued.push(PcodeData {
                    opc: OpCode::CPUI_LOAD,
                    outvar: Some(slot),
                    invar: Some(loadvars),
                    isize: 2,
                });
                let mut ptrvn = VarnodeData::default();
                let spc = self.generate_pointer(vn, &mut ptrvn)?;
                self.cache.pool[loadvars + 1] = ptrvn;
                // loadvars[0] = const_space spaceid (LOSS-015: store index)
                self.cache.pool[loadvars].space = Some(Rc::clone(&self.const_space));
                self.cache.pool[loadvars].offset = spaceid_const(&spc);
                self.cache.pool[loadvars].size = SIZEOF_SPACE;
                if vn.get_offset().get_select() == VField::VOffsetPlus {
                    self.generate_pointer_add(load_op, vn)?;
                }
            }
        }
        if isize > 0 && op.get_in(0).is_relative() {
            self.cache.pool[invars].offset =
                self.cache.pool[invars].offset.wrapping_add(u64::from(self.get_label_base()));
            self.cache.add_label_ref(invars);
        }
        let thisop = self.cache.issued.len();
        self.cache.issued.push(PcodeData {
            opc: op.get_opcode(),
            outvar: None,
            invar: (isize > 0).then_some(invars),
            isize,
        });
        if let Some(outvn) = op.get_out() {
            let out = self.cache.allocate_varnodes(1);
            if self.generate_location(outvn, out)? {
                // Reuse the output slot as the start of the STORE inputs.
                let storevars = out;
                self.cache.allocate_varnodes(2);
                self.cache.pool.swap(out, storevars + 2);
                self.cache.issued[thisop].outvar = Some(storevars + 2);
                let store_op = self.cache.issued.len();
                self.cache.issued.push(PcodeData {
                    opc: OpCode::CPUI_STORE,
                    outvar: None,
                    invar: Some(storevars),
                    isize: 3,
                });
                let mut ptrvn = VarnodeData::default();
                let spc = self.generate_pointer(outvn, &mut ptrvn)?;
                self.cache.pool[storevars + 1] = ptrvn;
                self.cache.pool[storevars].space = Some(Rc::clone(&self.const_space));
                self.cache.pool[storevars].offset = spaceid_const(&spc);
                self.cache.pool[storevars].size = SIZEOF_SPACE;
                if outvn.get_offset().get_select() == VField::VOffsetPlus {
                    self.generate_pointer_add(store_op, outvn)?;
                }
            } else {
                self.cache.issued[thisop].outvar = Some(out);
            }
        }
        Ok(())
    }

    /// C++ `SleighBuilder::appendBuild`.
    fn append_build(&mut self, bld: &OpTpl, secnum: i32) -> KunaResult<()> {
        let index = bld.get_in(0).get_offset().get_real() as i32; // C++ uintb -> int4
        let ct = self.walker().get_constructor_inner()?;
        let opid = self.table.get_constructor(ct)?.get_operand(index)?;
        let opsym = self
            .table
            .find_symbol_by_id(opid)
            .ok_or_else(|| KunaError::sleigh("appendBuild: operand undefined"))?;
        let SymbolKind::Operand(op) = opsym.kind() else { return Ok(()) };
        let sym = match op.get_defining_symbol() {
            Some(d) => d,
            None => return Ok(()),
        };
        let defsym = self
            .table
            .find_symbol_by_id(sym)
            .ok_or_else(|| KunaError::sleigh("appendBuild: defining symbol undefined"))?;
        if defsym.get_type() != SymbolType::Subtable {
            return Ok(());
        }
        self.push_operand(index)?;
        let cur_ct = self.walker().get_constructor_inner()?;
        if secnum >= 0 {
            let construct = self.table.get_constructor(cur_ct)?.get_named_templ(secnum);
            match construct {
                None => self.build_empty(cur_ct, secnum)?,
                Some(handle) => {
                    let tpl = self.templ(handle);
                    self.build(Some(tpl), secnum)?
                }
            }
        } else {
            let handle = self.table.get_constructor(cur_ct)?.get_templ();
            let tpl = handle.map(|h| self.templ(h));
            self.build(tpl, -1)?;
        }
        self.pop_operand();
        Ok(())
    }

    /// C++ `SleighBuilder::delaySlot`.
    fn delay_slot(&mut self, op: &OpTpl) -> KunaResult<()> {
        let saved_cur = self.cur.clone();
        let saved_ctx = self.cur_ctx;
        let saved_cross = self.cross_ctx;
        let old_uniqueoffset = self.uniqueoffset;

        // Resolution already chose the complete group in issue order.
        let first = self.cache.issued.len();
        let slots = if op.is_delay_issues() {
            let start = self.next_slot;
            self.next_slot += op.get_in(0).get_offset().get_real() as usize;
            if self.next_slot > self.slot_end {
                return Err(KunaError::sleigh("Delay directive exceeds resolved group"));
            }
            start..self.next_slot
        } else {
            1..self.slot_end
        };
        for idx in slots {
            self.build_delay_instruction(idx)?;
        }
        // A transfer with no slots of its own passes the length check.
        // In a counted group it could escape before the owner's decision.
        // Constant-space branches are local p-code labels, not transfers.
        if op.is_delay_issues() {
            for issued in &self.cache.issued[first..] {
                let transfer = match issued.opc {
                    OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => issued.invar
                        .and_then(|i| self.cache.pool[i].space.as_ref())
                        .is_some_and(|space| space.get_type() != spacetype::IPTR_CONSTANT),
                    OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => true,
                    _ => false,
                };
                if transfer {
                    return Err(KunaError::lowlevel("Control transfer in a counted delay slot"));
                }
            }
        }
        self.cur = saved_cur;
        self.cur_ctx = saved_ctx;
        self.cross_ctx = saved_cross;
        self.uniqueoffset = old_uniqueoffset;
        Ok(())
    }

    /// C++ `SleighBuilder::setLabel`.
    fn set_label(&mut self, op: &OpTpl) -> KunaResult<()> {
        let id = op.get_in(0).get_offset().get_real() as u32; // C++ uintb -> uint4
        self.cache.add_label(id.wrapping_add(self.get_label_base()));
        Ok(())
    }

    /// C++ `SleighBuilder::appendCrossBuild`.
    fn append_cross_build(&mut self, bld: &OpTpl, secnum: i32) -> KunaResult<()> {
        if secnum >= 0 {
            return Err(KunaError::lowlevel("CROSSBUILD directive within a named section"));
        }
        let secnum = bld.get_in(1).get_offset().get_real() as i32; // C++ uintb -> int4
        let vn = bld.get_in(0);
        let spc = vn
            .get_space()
            .fix_space(&self.walker())?
            .ok_or_else(|| KunaError::sleigh("crossbuild: null space"))?;
        let addr = spc.wrap_offset(vn.get_offset().fix(&self.walker())?);

        let saved_cur = self.cur.clone();
        let saved_ctx = self.cur_ctx;
        let saved_cross = self.cross_ctx;
        let old_uniqueoffset = self.uniqueoffset;

        let newaddr = Address::new(Rc::clone(&spc), addr);
        self.set_unique_offset(&newaddr);
        let idx = if let Some(idx) = self.find_context(&newaddr) {
            idx
        } else {
            // Resolve handles in the target's decode context. Only its named
            // section runs here: do not replay its globalset or main template.
            if let Some(image) = self.image {
                Sleigh::check_mapped_instruction(image, &newaddr, 1)?;
            }
            let ctx = self.engine.obtain_context(&newaddr, ParseState::Pcode)?;
            if let Some(image) = self.image {
                Sleigh::check_mapped_instruction(image, &newaddr, ctx.get_length())?;
            }
            self.contexts.push(ResolvedCtx { addr: newaddr, ctx });
            self.contexts.len() - 1
        };
        self.cur_ctx = idx;
        self.cross_ctx = Some(saved_ctx);
        self.cur = WalkCursor::new();
        self.cur.point = Some(self.contexts[idx].ctx.base_state);
        let ct = self.walker().get_constructor_inner()?;
        let construct = self.table.get_constructor(ct)?.get_named_templ(secnum);
        match construct {
            None => self.build_empty(ct, secnum)?,
            Some(handle) => {
                let tpl = self.templ(handle);
                self.build(Some(tpl), secnum)?
            }
        }
        self.cur = saved_cur;
        self.cur_ctx = saved_ctx;
        self.cross_ctx = saved_cross;
        self.uniqueoffset = old_uniqueoffset;
        Ok(())
    }
}

impl SleighBuilder<'_> {
    /// Emit one resolved delay-slot instruction, walked from its base state.
    fn build_delay_instruction(&mut self, idx: usize) -> KunaResult<()> {
        let slot = &self.contexts[idx];
        if slot.ctx.get_parser_state() != ParseState::Pcode {
            return Err(KunaError::lowlevel("Could not obtain cached delay slot instruction"));
        }
        let (addr, base_state) = (slot.addr.clone(), slot.ctx.base_state);
        self.set_unique_offset(&addr);
        self.cur_ctx = idx;
        self.cross_ctx = None;
        self.cur = WalkCursor::new();
        self.cur.point = Some(base_state);
        let ct = self.walker().get_constructor_inner()?;
        let handle = self.table.get_constructor(ct)?.get_templ();
        let tpl = handle.map(|h| self.templ(h));
        self.build(tpl, -1)
    }

    /// Look up the main instruction, a delay slot or an earlier CROSSBUILD
    /// target. All three enter the set with their p-code handles resolved.
    fn find_context(&self, addr: &Address) -> Option<usize> {
        self.contexts.iter().position(|c| &c.addr == addr)
    }
}

/// LOSS-015: a LOAD/STORE space-pointer constant stores the space's manager
/// index in place of the C++ heap pointer `(uintb)(uintp)spc`.
fn spaceid_const(spc: &Rc<AddrSpace>) -> u64 {
    spc.get_index() as u64 // cast: manager index, small and non-negative
}

/// C++ `sizeof(spc)` (a `void *`): the size stored on a LOAD/STORE space
/// pointer constant.  The golden fixtures were generated on a 64-bit host.
const SIZEOF_SPACE: u32 = 8;


// ---------------------------------------------------------------------------
// Sleigh engine (sleigh.hh/.cc)
// ---------------------------------------------------------------------------

/// C++ `Sleigh : SleighBase`: a full SLEIGH engine.
///
/// Each `oneInstruction`/`instructionLength` checks out a reset
/// [`ParserContext`] from a scratch pool. The load image and context
/// database/cache sit behind `RefCell` so the `const` C++ trait methods stay
/// `&self` (see module docs).
pub struct Sleigh {
    /// The SLEIGH spec core (spaces, symbol table, templates, register map).
    base: SleighBase,
    /// The mapped bytes of the program (C++ `LoadImage *loader`).
    ///
    /// Wrapped in an [`Rc`] so the IR-boundary `glb` skeleton (the
    /// `kuna_decomp::context::ArchContext` the Funcdata holds) can share read access for
    /// jump-table LOAD emulation (`EmulateFunction::executeLoad`); the C++
    /// `Architecture::loader` is a long-lived `LoadImage *` reached identically
    /// from both the engine and the emulator.
    loader: Rc<RefCell<Box<dyn LoadImage>>>,
    /// Database of context values steering disassembly (C++ `context_db`).
    context_db: RefCell<Box<dyn ContextDatabase>>,
    /// Cache of recently used context values (C++ `cache`).
    cache: RefCell<ContextCache>,
    /// Reusable parser arenas. Checked-out contexts are removed from the pool,
    /// so nested `inst_next2` and delay-slot decodes receive distinct storage.
    parser_contexts: Rc<RefCell<Vec<Box<ParserContext>>>>,
    /// Reusable p-code arena, moved out during decoding so nested calls can
    /// use a separate arena.
    pcode_cacher: RefCell<PcodeCacher>,
    /// Reusable storage for the main instruction and its delay-slot contexts.
    ctx_vec: RefCell<Vec<ResolvedCtx>>,
    assembly_buffers: RefCell<(String, String)>,
    constructor_matches: RefCell<Vec<ConstructorMatch>>,
    primitive_operands: OnceCell<OperandPlans>,
    /// The context commits of the most recent `one_instruction`.
    last_commits: RefCell<Vec<ContextCommitRecord>>,
    context_queries: std::cell::Cell<u64>,
    /// (kuna) Synthetic instructions served instead of decoding bytes.
    kuna_overlay: RefCell<Option<Rc<crate::kuna_pcodeoverlay::PcodeOverlay>>>,
}

/// C++ `Sleigh::initialize`'s decode of the `.sla` bytes into `base`.
fn decode_sla(
    base: &mut SleighBase,
    sla_bytes: &[u8],
    register_context: impl FnMut(&[u8], i32, i32) -> KunaResult<()>,
) -> KunaResult<()> {
    // The C++ `FormatDecode decoder(this)` aliases the
    // `AddrSpaceManager` that `SleighBase::decode` simultaneously
    // mutates via `insertSpace` (it IS the manager, by inheritance):
    // a raw-pointer back-reference (LOSS-020).  The reads
    // (`read_space`) only ever happen AFTER the relevant inserts, and
    // never while the decoder holds a borrow across an insert, so the
    // aliasing is sound; Rust cannot prove the temporal disjointness,
    // so we mirror the C++ raw pointer with a contained `unsafe`
    // re-borrow.
    //
    // SAFETY: `base.manager` outlives `decoder` (both live for
    // this call); `SleighBase::decode` mutates the manager only via
    // `insert_space`/`set_default_code_space` in `decode_sla_spaces`,
    // strictly before any `read_space` the symbol-table decode issues,
    // so no manager read and mutation overlap in time.
    let manager_ptr: *const AddrSpaceManager = &*base.manager;
    let mut decoder = crate::slaformat::FormatDecode::new(unsafe { &*manager_ptr });
    decoder.ingest_stream(sla_bytes)?;
    base.decode(&mut decoder, register_context)
}

/// A constructor decision reads only instruction bits (relative to the operand
/// offset) and context words. Keep at most eight matches; operand evaluation and
/// lifting still run at each address, including all context changes.
struct ConstructorMatch {
    table: u32,
    offset: u32,
    bytes: [u8; MAX_INSTRUCTION_LEN as usize],
    context: Vec<u32>,
    constructor: u32,
}

// ---------------------------------------------------------------------------
// Instruction-mask accessor (FID / AIF fingerprinting prerequisite)
// ---------------------------------------------------------------------------

/// Instruction bytes, fixed encoding bits and operand classifications from
/// [`Sleigh::instruction_mask`].
///
/// `fixed_mask.len() == bytes.len() == length as usize`. For fingerprinting,
/// `bytes[i] & fixed_mask[i]` selects fixed bits; `!fixed_mask[i]` selects
/// unpinned bits.
#[derive(Debug, Clone)]
pub struct InsnMask {
    /// The raw instruction bytes (length `length`).
    pub bytes: Vec<u8>,
    /// `fixed_mask[i]` has a 1 wherever SLEIGH pins a fixed encoding bit that no
    /// operand claims (Ghidra's `getInstructionMask`).
    pub fixed_mask: Vec<u8>,
    /// The instruction length in bytes (C++ `instructionLength`).
    pub length: i32,
    /// Per-operand views: the value-bit range and the classified op-objects.
    pub operands: Vec<OperandView>,
}

/// One operand of a decoded instruction, as seen by the mask accessor.
#[derive(Debug, Clone)]
pub struct OperandView {
    /// The instruction bits the operand claims (Ghidra's `getOperandValueMask`).
    pub value_mask: Vec<u8>,
    /// The classified objects the operand resolves to (a register, a scalar
    /// immediate, or a code/data address).
    pub objects: Vec<OpObject>,
}

/// A classified operand object (the FID `OperandValue`/`Varnode` analog): what
/// the operand's resolved [`FixedHandle`] turned out to denote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpObject {
    /// A scalar/immediate (constant-space handle).  `signed` is the resolved
    /// value; `is_address` marks a scalar SLEIGH flagged as a code address.
    Scalar { signed: i64, whole_operand: bool, is_address: bool },
    /// A register (register-space handle) at the given register-space offset.
    Register { offset: u64 },
    /// A code/data address (any other resolved space).
    Address,
}

impl Sleigh {
    /// C++ `Sleigh(LoadImage *ld,ContextDatabase *c_db)`.
    pub fn new(loader: Box<dyn LoadImage>, context_db: Box<dyn ContextDatabase>) -> Sleigh {
        Sleigh {
            base: SleighBase::new(),
            loader: Rc::new(RefCell::new(loader)),
            context_db: RefCell::new(context_db),
            cache: RefCell::new(ContextCache::new()),
            parser_contexts: Rc::new(RefCell::new(Vec::new())),
            pcode_cacher: RefCell::new(PcodeCacher::new()),
            ctx_vec: RefCell::new(Vec::new()),
            assembly_buffers: RefCell::new((String::new(), String::new())),
            constructor_matches: RefCell::new(Vec::new()),
            primitive_operands: OnceCell::new(),
            last_commits: RefCell::new(Vec::new()),
            context_queries: std::cell::Cell::new(0),
            kuna_overlay: RefCell::new(None),
        }
    }

    /// Share the program load image (C++ `Architecture::loader`) so the
    /// IR-boundary `glb` skeleton can read read-only memory (jump-table
    /// emulation).  The returned `Rc` aliases the engine's loader; `set_loader`
    /// replaces the inner `Box` in place, so a shared handle stays current.
    pub fn loader_rc(&self) -> Rc<RefCell<Box<dyn LoadImage>>> {
        Rc::clone(&self.loader)
    }

    /// Borrow the SLEIGH spec core.
    pub fn base(&self) -> &SleighBase {
        &self.base
    }

    /// Mutably borrow the SLEIGH spec core (the `Architecture` reaches its
    /// `manager_mut` through this to insert the fspec/iop/join spaces during
    /// `restoreFromSpec`, LOSS-132).
    pub fn base_mut(&mut self) -> &mut SleighBase {
        self.constructor_matches.get_mut().clear();
        self.primitive_operands.take();
        &mut self.base
    }

    fn primitive_operand(&self, table: &SymbolTable, ct: ConstructorRef, index: i32) -> Option<&OperandPlan> {
        if !std::ptr::eq(table, &self.base.symtab) {
            return None;
        }
        let plans = match self.primitive_operands.get() {
            Some(plans) => plans,
            None => self.prepare_primitive_operands(table),
        };
        plans.get(table, ct, index)
    }

    #[cold]
    fn prepare_primitive_operands(&self, table: &SymbolTable) -> &OperandPlans {
        self.primitive_operands.get_or_init(|| OperandPlans::new(table))
    }

    /// Share the single address-space manager (LOSS-132): the `Rc` the lift
    /// populated, handed to the `Architecture` / `Funcdata::glb` so every
    /// subsystem keys state by the same space identities/indices.
    pub fn manager_rc(&self) -> Rc<AddrSpaceManager> {
        self.base.manager_rc()
    }

    /// Replace the load image (C++ `Sleigh::reset` keeps the rest of the
    /// engine; the lift gate installs the corpus image after the `.sla` is
    /// decoded so the image can be opened against the engine's manager).
    pub fn set_loader(&mut self, loader: Box<dyn LoadImage>) {
        *self.loader.borrow_mut() = loader;
    }

    /// Read `sz` (<=8) bytes of a Varnode's worth of value from the load image
    /// (C++ `EmulatePcodeOp::getLoadImageValue` / `EmulateSnippet::getLoadImageValue`,
    /// `emulateutil.cc:30`/`150`): `loadFill` a full `uintb` worth of bytes at
    /// the address, then byte-swap to host order if the space endianness differs
    /// from the host, and mask/shift down to `sz`.  Used by jump-table emulation
    /// (`EmulateFunction::executeLoad`) to read read-only switch tables.
    pub fn read_loadimage_value(&self, addr: &Address, sz: i32) -> KunaResult<u64> {
        use kuna_base::address::byte_swap;
        use kuna_base::types::HOST_ENDIAN;
        let mut buf = [0u8; 8]; // sizeof(uintb)
        self.loader.borrow_mut().load_fill(&mut buf, addr)?;
        let big = addr.is_big_endian();
        // C++ reads the raw uintb in host byte order off the filled buffer.
        let mut res = if HOST_ENDIAN == 1 {
            u64::from_be_bytes(buf)
        } else {
            u64::from_le_bytes(buf)
        };
        if (HOST_ENDIAN == 1) != big {
            res = byte_swap(res, 8); // byte_swap(res,sizeof(uintb))
        }
        if big && (sz as usize) < 8 {
            res >>= (8 - sz as u32) * 8;
        } else {
            res &= kuna_base::address::calc_mask(sz);
        }
        Ok(res)
    }

    /// C++ `Sleigh::allowContextSet`.
    pub fn allow_context_set(&self, val: bool) {
        self.cache.borrow_mut().allow_set(val);
    }

    /// Install a [`RegisterLookup`] on the engine's address-space manager (the
    /// kuna stand-in for the C++ `AddrSpace::trans` back-pointer that
    /// `getDefaultCodeSpace()->getTrans()` reaches).  The lookup is a standalone
    /// snapshot of the engine's register cross-reference, so there is no `Rc`
    /// cycle back into `self`.
    ///
    /// This must run after the `.sla` decode populated the register table and
    /// while the engine is still the sole `Rc` owner of the manager (before the
    /// `glb`/`open_image` share it) — i.e. in the bootstrap, right before the
    /// spec decode that resolves register names (`<context_data>` tracked sets,
    /// `<pentry>` `<addr name=…>`, etc.).
    pub fn install_register_lookup(&mut self) -> KunaResult<()> {
        let lookup: Rc<dyn RegisterLookup> =
            Rc::new(crate::sleighbase::SnapshotRegisterLookup::from_base(&self.base));
        self.base.manager_mut().set_register_lookup(lookup);
        Ok(())
    }

    /// Run a closure with mutable access to the engine's [`ContextDatabase`] (C++
    /// `glb->context`, the `ContextDatabase*` the translator holds).  The console
    /// `set context`/`set track` commands paint context/tracked values through
    /// this; the borrow is scoped to the closure so it never overlaps a decode.
    pub fn with_context_db_mut<R>(&self, f: impl FnOnce(&mut dyn ContextDatabase) -> R) -> R {
        let mut db = self.context_db.borrow_mut();
        f(&mut **db)
    }

    /// (kuna) A copy of the context database and its cache as they stand, for
    /// [`Self::kuna_restore_context`].
    pub fn kuna_context_snapshot(&self) -> crate::kuna_contextscope::ContextSnapshot {
        crate::kuna_contextscope::ContextSnapshot::of(&self.context_db, &self.cache)
    }

    /// (kuna) Put back the context database and its cache `snapshot` copied, so
    /// every later decode reads the context values and boundaries they held.
    /// Not inside a decode: an open decode journal is dropped with the database.
    pub fn kuna_restore_context(&self, snapshot: &crate::kuna_contextscope::ContextSnapshot) {
        snapshot.restore(&self.context_db, &self.cache);
    }

    /// Resolve a register by name to its [`VarnodeData`] storage (C++
    /// `Translate::getRegister(name)`).  Used by `set track` to record the tracked
    /// register's location.
    pub fn get_register_varnode(
        &self,
        nm: &[u8],
    ) -> KunaResult<kuna_num::pcoderaw::VarnodeData> {
        self.base.get_register(nm)
    }

    /// C++ `Sleigh::initialize(DocumentStorage&)`: load the `.sla` and prepare
    /// the engine.  The `.sla` bytes are supplied directly (the C++ resolves
    /// the file name from the `<sleigh>` tag; the Rust caller passes the raw
    /// compressed file contents).
    pub fn initialize_from_sla(&mut self, sla_bytes: &[u8]) -> KunaResult<()> {
        self.constructor_matches.get_mut().clear();
        self.primitive_operands.take();
        if !self.base.is_initialized() {
            let db_cell = &self.context_db;
            let register_context = |nm: &[u8], sb: i32, eb: i32| -> KunaResult<()> {
                db_cell.borrow_mut().register_variable(nm, sb, eb)
            };
            if self.base.manager.num_spaces() == 0 {
                let template = crate::kuna_slacache::template(sla_bytes, || {
                    let mut core = SleighBase::new();
                    decode_sla(&mut core, sla_bytes, |_, _, _| Ok(()))?;
                    Ok(core)
                })?;
                if let Some(core) = template {
                    self.base = core.clone_decoded(register_context)?;
                    return Ok(());
                }
            }
            return decode_sla(&mut self.base, sla_bytes, register_context);
        }
        // Re-registration path (engine reused with a new program): re-register
        // the context variables with the (new) database.
        let db = &mut **self.context_db.borrow_mut();
        self.base.reregister_context(|nm, sb, eb| db.register_variable(nm, sb, eb))?;
        Ok(())
    }

    /// C++ `Translate::getConstantSpace` via the manager.
    fn const_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.base.manager.get_constant_space().expect("constant space registered"))
    }

    /// C++ `Translate::getUniqueSpace` via the manager.
    fn unique_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.base.manager.get_unique_space().expect("unique space registered"))
    }

    /// Load the instruction bytes for `addr` into `pos.buf` (C++
    /// `loader->loadFill(pos.getBuffer(),16,pos.getAddr())`).
    fn load_fill_context(&self, pos: &mut ParserContext) -> KunaResult<()> {
        let addr = pos.addr.clone();
        let buf = pos.get_buffer_mut();
        self.loader.borrow_mut().load_fill(buf, &addr)
    }

    /// Check out a reset parser context positioned at `addr`.
    fn checkout_context(&self, addr: &Address) -> ParserContextGuard {
        let contextsize = self.context_db.borrow().get_context_size();
        let const_space = self.const_space();
        let pooled = {
            let mut pool = self.parser_contexts.borrow_mut();
            pool.pop()
        };
        let mut pos = pooled.unwrap_or_else(|| {
            let mut pos = ParserContext::new(contextsize);
            pos.initialize(Rc::clone(&const_space), INITIAL_STATE_NUM);
            Box::new(pos)
        });
        pos.reset(contextsize, const_space, addr.clone());
        ParserContextGuard {
            context: Some(pos),
            pool: Rc::clone(&self.parser_contexts),
        }
    }

    fn resolve_cached(
        &self,
        subtable: &crate::slghsymbol::SubtableSymbol,
        table: u32,
        walker: &ParserWalker<'_>,
    ) -> KunaResult<u32> {
        let offset = walker.ctx.state[walker.point()].offset;
        let mut saved = self.constructor_matches.borrow_mut();
        if let Some(previous) = saved.iter().find(|previous|
            previous.table == table && previous.offset == offset &&
            previous.bytes == walker.ctx.buf && previous.context == walker.ctx.context) {
            return Ok(previous.constructor);
        }
        let constructor = subtable.resolve(walker)?;
        let mut previous = if saved.len() == 8 {
            saved.remove(0)
        } else {
            ConstructorMatch { table, offset, bytes: walker.ctx.buf,
                context: Vec::new(), constructor }
        };
        previous.table = table;
        previous.offset = offset;
        previous.bytes = walker.ctx.buf;
        previous.context.clone_from(&walker.ctx.context);
        previous.constructor = constructor;
        saved.push(previous);
        Ok(constructor)
    }

    /// C++ `Sleigh::resolve`: build the constructor tree (disassembly state).
    fn resolve(
        &self,
        pos: &mut ParserContext,
        reuse_matches: bool,
        mut fixed: Option<&mut kuna_operandmask::PatternBits>,
        need_handles: bool,
        image: Option<&dyn ImageBytes>,
    ) -> KunaResult<()> {
        self.load_fill_context(pos)?;
        // loadContext: pull context words for the current address.
        {
            let db = self.context_db.borrow();
            let mut cache = self.cache.borrow_mut();
            let addr = pos.addr.clone();
            cache.get_context(&**db, &addr, &mut pos.context);
        }
        pos.set_delay_slot(0);
        pos.delayissues = 0;
        pos.clear_commits();
        pos.handle_steps.clear();

        let table = &self.base.symtab;
        let root = self
            .base
            .root
            .ok_or_else(|| KunaError::sleigh("SLEIGH not initialized (no root)"))?;
        let mut walker = ParserWalkerChange::new(pos, table, self);
        walker.image = image;
        walker.deallocate_state();
        walker.set_offset(0);
        let subtable = subtable_ref(table, root)?;
        let root_ct_id = {
            let reader = walker.as_reader();
            if let Some(patterns) = fixed.as_deref_mut() {
                patterns.resolve(subtable, &reader, None)?
            } else if reuse_matches {
                self.resolve_cached(subtable, root, &reader)?
            } else {
                subtable.resolve(&reader)?
            }
        };
        let root_ref = ConstructorRef { table_id: root, ct_id: root_ct_id };
        walker.set_constructor(root_ref);
        // Allocation bounds the walk depth. Popping restores the parent constructor.
        let first = apply_context(table, root_ref, &mut walker)?;
        let mut root_operand = 0;
        let mut path = [first; MAX_DEPTH as usize];

        while walker.is_state() {
            let constructor = path[walker.cur.depth as usize];
            let mut oper = walker.get_operand();
            let numoper = constructor.get_num_operands();
            while oper < numoper {
                let opid = constructor.get_operand(oper)?;
                let opsym = table
                    .find_symbol_by_id(opid)
                    .ok_or_else(|| KunaError::sleigh("resolve: operand undefined"))?;
                let SymbolKind::Operand(op) = opsym.kind() else {
                    return Err(KunaError::sleigh("resolve: not an operand symbol"));
                };
                let offset_base = op.get_offset_base();
                let rel = op.get_relative_offset();
                let off = walker.get_offset(offset_base).wrapping_add(rel);
                if walker.cur.depth == 0 {
                    root_operand = opid;
                }
                walker.allocate_operand(oper)?;
                walker.set_offset(off);
                let triple = op.get_defining_symbol();
                let mut descended = false;
                if let Some(tsym) = triple {
                    let subct = {
                        let reader = walker.as_reader();
                        // Only the mask walk looks the subtable up: a plain decode
                        // would build and drop an error for every other operand.
                        let masked = fixed.as_deref_mut().and_then(|patterns| {
                            subtable_ref(table, tsym).ok().map(|subtable| (patterns, subtable))
                        });
                        match masked {
                            Some((patterns, subtable)) => {
                                Some(patterns.resolve(subtable, &reader, Some(root_operand))?)
                            }
                            None => resolve_triple(table, tsym, &reader, reuse_matches)?,
                        }
                    };
                    if let Some(subct_id) = subct {
                        let subct_ref = ConstructorRef { table_id: tsym, ct_id: subct_id };
                        walker.set_constructor(subct_ref);
                        let child = apply_context(table, subct_ref, &mut walker)?;
                        path[walker.cur.depth as usize] = child;
                        descended = true;
                    }
                }
                if descended {
                    break;
                }
                if need_handles {
                    walker.defer_handle(match triple {
                        Some(id) => HandleSource::Symbol(id),
                        None => HandleSource::Expression(opid),
                    });
                }
                let minlen = op.get_minimum_length();
                walker.set_current_length(minlen);
                walker.pop_operand();
                oper += 1;
            }
            if oper >= numoper {
                let ct_minlen = constructor.get_minimum_length();
                walker.calc_current_length(ct_minlen, numoper);
                if let Some(h) = constructor.get_templ() {
                    let template = &self.base.templates[h];
                    if need_handles && template.get_result().is_some() {
                        walker.defer_handle(HandleSource::Result(h));
                    }
                    let ds = template.delay_slot();
                    if ds > 0 {
                        walker.ctx.set_delay_slot(ds as i32); // C++ uint4 -> int4
                    }
                    let issues = template.delay_issues();
                    if issues > 0 {
                        if walker.ctx.delayissues != 0 {
                            return Err(KunaError::sleigh("Multiple delay slot directives in one instruction"));
                        }
                        walker.ctx.delayissues = issues;
                    }
                }
                walker.pop_operand();
            }
        }
        if pos.delayissues > 0 && pos.delayslot > 0 {
            return Err(KunaError::sleigh("Multiple delay slot directives in one instruction"));
        }
        // Padding cannot select a constructor, even if it selects a longer
        // encoding that consumes the selector. Loaders without a byte map
        // can vouch only for the instruction itself, never extra lookahead.
        // A zero-filled tail is mapped, so it can hold an instruction, but the
        // file does not state its bytes and they cannot be a selector either.
        if let Some(image) = image {
            Self::check_mapped_instruction(image, &pos.addr, pos.get_length())?;
        }
        let end = pos.context_end.get();
        if end > 0 {
            // A checked map can veto a read but cannot supply a byte the
            // loader lacks. Without a byte map, trust only consumed bytes.
            let in_loader = self.loader.borrow().supplied_bytes(&pos.addr, end as u32);
            if !in_loader.unwrap_or(end <= pos.get_length()) || image.is_some_and(|map| {
                crate::loadimage::supplied_span(pos.addr.get_space(), &pos.addr, end as u32,
                    |lo, hi| map.supplied_covers(lo, hi)) != Some(true)
            }) {
                // Stop this decode path, not other branches of the function.
                return Err(KunaError::bad_data(format!(
                    "Missing image bytes for context selection (need {end} bytes)"
                )));
            }
        }
        let naddr = &pos.addr + i64::from(pos.get_length());
        pos.set_naddr(naddr);
        pos.set_parser_state(ParseState::Disassembly);
        Ok(())
    }

    /// C++ `Sleigh::resolveHandles`.
    fn resolve_handles(&self, pos: &mut ParserContext) -> KunaResult<()> {
        let table = &self.base.symtab;
        let mut walker = ParserWalkerChange::new(pos, table, self);
        // Handle expressions may read inst_next or an earlier operand. Run
        // after computing naddr and in the same postorder as the parse.
        for i in 0..walker.ctx.handle_steps.len() {
            let step = walker.ctx.handle_steps[i];
            let point = walker.ctx.base_state - step.from_root;
            walker.cur.point = Some(point);
            walker.cur.depth = step.depth;
            let reader = walker.as_reader();
            let mut hand = FixedHandle::default();
            match step.source {
                HandleSource::Symbol(id) => {
                    let sym = table
                        .find_symbol_by_id(id)
                        .ok_or_else(|| KunaError::sleigh("resolveHandles: triple undefined"))?;
                    sym.get_fixed_handle(&mut hand, &reader, table)?;
                }
                HandleSource::Expression(id) => {
                    let sym = table
                        .find_symbol_by_id(id)
                        .ok_or_else(|| KunaError::sleigh("resolveHandles: operand undefined"))?;
                    let SymbolKind::Operand(op) = sym.kind() else {
                        return Err(KunaError::sleigh("resolveHandles: not an operand"));
                    };
                    let exp = op
                        .get_defining_expression()
                        .ok_or_else(|| KunaError::sleigh("resolveHandles: no defining expr"))?;
                    let value = exp.get_value(&reader)?;
                    hand.space = Some(pos_const_space(walker.ctx));
                    hand.offset_offset = value as u64;
                }
                HandleSource::Result(h) => {
                    let res = self.base.templates[h].get_result().expect("recorded template result");
                    res.fix(&mut hand, &reader)?;
                }
            }
            walker.ctx.state[point].hand = hand;
        }
        pos.set_parser_state(ParseState::Pcode);
        Ok(())
    }

    /// C++ `Sleigh::obtainContext`: resolve a checked-out context up to `state`.
    fn obtain_context(
        &self,
        addr: &Address,
        state: ParseState,
    ) -> KunaResult<ParserContextGuard> {
        self.obtain_context_with_match_cache(addr, state, false, None, None)
    }

    fn obtain_context_with_match_cache(
        &self,
        addr: &Address,
        state: ParseState,
        reuse_matches: bool,
        fixed: Option<&mut kuna_operandmask::PatternBits>,
        image: Option<&dyn ImageBytes>,
    ) -> KunaResult<ParserContextGuard> {
        self.context_queries.set(self.context_queries.get().wrapping_add(1));
        let mut pos = self.checkout_context(addr);
        let need_handles = state != ParseState::Disassembly;
        self.resolve(&mut pos, reuse_matches, fixed, need_handles, image)?;
        if !need_handles {
            return Ok(pos);
        }
        self.resolve_handles(&mut pos)?;
        Ok(pos)
    }

    /// Resolve whole slots until the declared byte minimum or issue count is
    /// reached. Only one of these bounds can be nonzero.
    #[inline(never)]
    fn resolve_delay_group<'a>(
        &'a self,
        main: &ParserContext,
        contexts: &mut Vec<ResolvedCtx>,
        image: Option<&dyn ImageBytes>,
        commits: &mut IssueCommits<'a>,
    ) -> KunaResult<i32> {
        self.check_issue_bytes(main, image)?;
        commits.apply(self, main)?;
        let primary = main.get_length();
        let mut length = primary;
        while contexts.len() < main.get_delay_issues() as usize || length - primary < main.get_delay_slot() {
            let addr = &main.addr + i64::from(length);
            if addr.get_offset() <= main.addr.get_offset() {
                return Err(KunaError::data_unavail("Delay slots run past the end of the address space"));
            }
            self.check_alignment(&addr)?;
            let slot = self.obtain_context_with_match_cache(&addr, ParseState::Pcode, false, None, image)?;
            if slot.get_delay_slot() > 0 || slot.get_delay_issues() > 0 {
                return Err(KunaError::lowlevel("Delay slot instruction has delay slots of its own"));
            }
            self.check_issue_bytes(&slot, image)?;
            commits.apply(self, &slot)?;
            length += slot.get_length();
            contexts.push(ResolvedCtx { addr, ctx: slot });
        }
        Ok(length)
    }

    /// An instruction in a delay group must consume bytes, and the image must
    /// supply all of them. A checked parse has already asked its own map.
    fn check_issue_bytes(&self, pos: &ParserContext, image: Option<&dyn ImageBytes>) -> KunaResult<()> {
        let length = pos.get_length();
        if !(1..=MAX_INSTRUCTION_LEN).contains(&length) {
            return Err(KunaError::bad_data(format!("Delay group instruction has length {length}")));
        }
        if image.is_none()
            && self.loader.borrow().supplied_bytes(&pos.addr, length as u32) == Some(false)
        {
            return Err(KunaError::data_unavail(format!(
                "Delay group bytes at {:#x} are not mapped",
                pos.addr.get_offset()
            )));
        }
        Ok(())
    }

    /// C++ `ParserContext::applyCommits`.
    fn apply_commits(&self, pos: &ParserContext) -> KunaResult<()> {
        if pos.contextcommit.is_empty() {
            return Ok(());
        }
        let table = &self.base.symtab;
        let mut walker = ParserWalker::new(pos, table, self);
        walker.base_state();
        for set in &pos.contextcommit {
            let sym = table
                .find_symbol_by_id(set.sym)
                .ok_or_else(|| KunaError::sleigh("applyCommits: symbol undefined"))?;
            let commitaddr = if sym.get_type() == SymbolType::Operand {
                let SymbolKind::Operand(op) = sym.kind() else {
                    return Err(KunaError::sleigh("applyCommits: not operand"));
                };
                let i = op.get_index();
                let child = pos.state[set.point].resolve.get(i as usize).copied()
                    .ok_or_else(|| KunaError::sleigh("applyCommits: operand not resolved"))?;
                let h = &pos.state[child].hand;
                Address::new(
                    h.space.clone().ok_or_else(|| KunaError::sleigh("applyCommits: null space"))?,
                    h.offset_offset,
                )
            } else {
                let mut hand = FixedHandle::default();
                sym.get_fixed_handle(&mut hand, &walker, table)?;
                Address::new(
                    hand.space.ok_or_else(|| KunaError::sleigh("applyCommits: null space"))?,
                    hand.offset_offset,
                )
            };
            let commitaddr = if commitaddr.is_constant() {
                // Convert the constant-space offset into the current space.
                let ws = pos.addr.get_space().expect("addr space").get_word_size();
                let newoff = AddrSpace::address_to_byte(commitaddr.get_offset(), ws);
                Address::new(Rc::clone(pos.addr.get_space().expect("addr space")), newoff)
            } else {
                commitaddr
            };
            self.last_commits.borrow_mut().push(ContextCommitRecord {
                addr: commitaddr.clone(),
                word: set.num,
                mask: set.mask,
                value: set.value,
            });
            let db = &mut **self.context_db.borrow_mut();
            let mut cache = self.cache.borrow_mut();
            if set.flow {
                cache.set_context(db, &commitaddr, set.num, set.mask, set.value);
            } else {
                let nextaddr = &commitaddr + 1;
                if nextaddr.get_offset() < commitaddr.get_offset() {
                    cache.set_context(db, &commitaddr, set.num, set.mask, set.value);
                } else {
                    cache.set_context_region(
                        db, &commitaddr, &nextaddr, set.num, set.mask, set.value,
                    );
                }
            }
        }
        Ok(())
    }

    /// C++ `ParserContext::getN2addr`: address of the instruction after next.
    fn compute_n2addr(&self, pos: &ParserContext) -> KunaResult<Address> {
        if pos.parsestate == ParseState::Uninitialized {
            return Err(KunaError::lowlevel("inst_next2 not available in this context"));
        }
        let length = self.instruction_length(&pos.naddr)?;
        Ok(&pos.naddr + i64::from(length))
    }
}

/// Collect printed handles and report whether the operand contributes anything
/// to Ghidra's print list, including text that is not an operand object.
fn collect_operand_handles(
    walker: &mut ParserWalker<'_>,
    slot: usize,
    out: &mut Vec<FixedHandle>,
) -> KunaResult<bool> {
    let node = &walker.ctx.state[walker.point()];
    let Some(&child_idx) = node.resolve.get(slot) else { return Ok(false) };
    let table = walker.table;
    let defining = operand_symbol(table, walker.get_constructor_inner()?, slot as i32)?
        .get_defining_symbol()
        .and_then(|id| table.find_symbol_by_id(id))
        .map(|symbol| symbol.kind());
    let child = &walker.ctx.state[child_idx];
    let handle = &child.hand;
    match defining {
        Some(SymbolKind::Name(name)) => {
            return Ok(name.get_name_table().get(handle.offset_offset as usize)
                .is_some_and(|token| !token.is_empty()));
        }
        Some(SymbolKind::Subtable(_)) => {}
        _ => {
            let mut handle = handle.clone();
            // An operand defined by an expression is as wide as its token.
            if handle.offset_space.is_none() {
                handle.offset_size = if defining.is_none() { child.length.max(0) as u32 } else { 0 };
            }
            out.push(handle);
            return Ok(true);
        }
    }
    walker.push_operand_inner(slot as i32)?;
    let constructor = table.get_constructor(walker.get_constructor_inner()?)?;
    let start = out.len();
    let mut last_slot = 0;
    let mut contributing_operands = 0;
    let mut has_text = false;
    for piece in constructor.get_print_pieces() {
        if let [b'\n', index, ..] = piece.as_slice() {
            let idx = usize::from(index - b'A');
            if collect_operand_handles(walker, idx, out)? {
                contributing_operands += 1;
                last_slot = idx;
            }
        } else if !piece.is_empty() {
            has_text = true;
        }
    }
    // Text contributes when printed through an operand, but not when it is a
    // literal print piece of this constructor.
    if contributing_operands == 1 && out.len() - start == 1 {
        if let Some(result) = constructor
            .get_templ()
            .and_then(|t| walker.engine.base.templates.get(t))
            .and_then(|t| t.get_result())
        {
            result.fix_print_piece(&mut out[start], walker, last_slot as i32);
        }
    }
    walker.pop_operand_inner();
    Ok(has_text || contributing_operands != 0)
}

/// Classify a resolved operand [`FixedHandle`] (Pcode state) into [`OpObject`]s
/// for the instruction-mask accessor, following Ghidra's `addHandleObject`.
///
/// That method **adds nothing** for an invalid handle, and for a RAM handle
/// whose `offset_space` is null it adds an address only when the handle resolves
/// to one. kuna's earlier version reported every such handle as an `Address`,
/// which injected op-object updates Ghidra never makes — a `MOV EBP,ESP` gained a
/// phantom `Address` object and the fingerprint matched nothing.
///
/// A register-space handle is a register at its offset; a constant-space handle
/// is a scalar immediate (`is_code_address` carries SLEIGH's marking for a
/// scalar that denotes a code address); a RAM handle with a register
/// `offset_space` is the register it dereferences.
fn classify_handle_into(
    hand: &FixedHandle,
    is_code_address: bool,
    whole_operand: bool,
    pointer: u32,
    out: &mut Vec<OpObject>,
) {
    let Some(space) = hand.space.as_ref() else {
        // Invalid handle (`handle.isInvalid()`): nothing to add.
        return;
    };
    let space_type = space.get_type();
    // Ghidra's `TYPE_REGISTER`; kuna models the register space as a processor
    // space named `register`.
    if space.get_name() == "register" {
        out.push(OpObject::Register { offset: hand.offset_offset });
        return;
    }
    if space_type == spacetype::IPTR_CONSTANT {
        out.push(OpObject::Scalar {
            signed: signed_scalar(hand, pointer),
            // Ghidra's `OperandType.isScalar(operandType)` — a property of the
            // CONTAINING operand, not of this leaf. A displacement inside a
            // memory operand is only one component, so a magnitude >= 256 is
            // suppressed to FID's placeholder rather than counted.
            whole_operand,
            is_address: is_code_address,
        });
        return;
    }
    // Ghidra's `TYPE_RAM`: a normal processor space.
    if space_type == spacetype::IPTR_PROCESSOR || space_type == spacetype::IPTR_SPACEBASE {
        match hand.offset_space.as_ref() {
            // A static RAM handle is a code/data address. Ghidra's
            // `getHandleAddr` refuses a null truncated address, which a RAM
            // handle always has, so this is the address arm.
            None => out.push(OpObject::Address),
            // A dynamic pointer to a register is that register.
            Some(offset_space) if offset_space.get_name() == "register" => {
                out.push(OpObject::Register { offset: hand.offset_offset });
            }
            // Ghidra's `addHandleObject` falls through to `return false` here:
            // a RAM handle dereferencing a non-register space adds NO object.
            Some(_) => {}
        }
        return;
    }
    // Any other space (unique, overlay, ...) contributes no object, matching
    // `addHandleObject`'s fall-through `return false`.
}

/// Ghidra's `Scalar.getSignedValue`: the constant sign-extended from the
/// handle's own width, or from `pointer` bytes when it states none.
fn signed_scalar(hand: &FixedHandle, pointer: u32) -> i64 {
    let size = [hand.size, hand.offset_size, pointer].into_iter().find(|&size| size != 0).unwrap_or(8);
    let unused = 64u32.saturating_sub(size.saturating_mul(8));
    ((hand.offset_offset << unused) as i64) >> unused
}

/// Helper: borrow a [`SubtableSymbol`](crate::slghsymbol::SubtableSymbol) by symbol id (C++ blind cast).
fn subtable_ref(table: &SymbolTable, id: u32) -> KunaResult<&crate::slghsymbol::SubtableSymbol> {
    let sym = table
        .find_symbol_by_id(id)
        .ok_or_else(|| KunaError::sleigh("subtable id undefined"))?;
    match sym.kind() {
        SymbolKind::Subtable(s) => Ok(s),
        _ => Err(KunaError::sleigh("symbol is not a subtable")),
    }
}

/// C++ `TripleSymbol::resolve`, optionally answered from the recent matches.
fn resolve_triple(
    table: &SymbolTable,
    id: u32,
    walker: &ParserWalker<'_>,
    reuse_matches: bool,
) -> KunaResult<Option<u32>> {
    let sym = table
        .find_symbol_by_id(id)
        .ok_or_else(|| KunaError::sleigh("triple symbol undefined"))?;
    if let SymbolKind::Subtable(subtable) = sym.kind() {
        return if reuse_matches {
            walker.engine.resolve_cached(subtable, id, walker).map(Some)
        } else {
            subtable.resolve(walker).map(Some)
        };
    }
    sym.resolve(walker)
}

/// C++ `Constructor::applyContext` via the symbol table + mutating walker.
fn apply_context<'t>(
    table: &'t SymbolTable,
    ct: ConstructorRef,
    walker: &mut ParserWalkerChange<'_>,
) -> KunaResult<&'t crate::slghsymbol::Constructor> {
    let constructor = table.get_constructor(ct)?;
    for change in constructor.get_context_changes() {
        change.apply(walker)?;
    }
    Ok(constructor)
}

/// The constant space of a parser context.
fn pos_const_space(pos: &ParserContext) -> Rc<AddrSpace> {
    pos.get_const_space()
}


// ParserWalkerChange implements the full walker boundary (reads delegate to a
// transient ParserWalker view; mutations go straight to the context).
impl PatternExpressionContext for ParserWalkerChange<'_> {
    fn get_instruction_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        let off = self.ctx.state[self.point()].offset;
        self.ctx.get_selector_bytes(byteoff, numbytes, off)
    }
    fn get_context_bytes(&self, byteoff: i32, numbytes: i32) -> KunaResult<u32> {
        self.ctx.get_context_bytes(byteoff, numbytes)
    }
    fn get_addr(&self) -> Address {
        self.ctx.get_addr().clone()
    }
    fn get_naddr(&self) -> Address {
        self.ctx.get_naddr().clone()
    }
    fn get_n2addr(&self) -> KunaResult<Address> {
        self.engine.compute_n2addr(self.ctx)
    }
    fn operand_value(&self, index: i32, table_id: u32, ct_id: u32) -> KunaResult<i64> {
        self.as_reader().operand_value_for::<true>(index, table_id, ct_id)
    }
}

impl SymbolWalker for ParserWalkerChange<'_> {
    fn push_operand(&mut self, i: i32) -> KunaResult<()> {
        ParserWalkerChange::push_operand(self, i)
    }
    fn pop_operand(&mut self) -> KunaResult<()> {
        ParserWalkerChange::pop_operand(self);
        Ok(())
    }
    fn get_constructor(&self) -> KunaResult<ConstructorRef> {
        ParserWalkerChange::get_constructor(self)
    }
    fn get_fixed_handle(&self, i: i32) -> KunaResult<FixedHandle> {
        self.borrow_fixed_handle(i).map(Cow::into_owned)
    }
    fn borrow_fixed_handle(&self, i: i32) -> KunaResult<Cow<'_, FixedHandle>> {
        let pt = &self.ctx.state[self.point()];
        let child = pt.resolve.get(i as usize).copied()
            .ok_or_else(|| KunaError::sleigh("getFixedHandle: operand not resolved"))?;
        Ok(Cow::Borrowed(&self.ctx.state[child].hand))
    }
    fn get_const_space(&self) -> Rc<AddrSpace> {
        self.ctx.get_const_space()
    }
    fn get_cur_space(&self) -> Rc<AddrSpace> {
        self.ctx.get_cur_space()
    }
    fn get_dest_addr(&self) -> KunaResult<Address> {
        Ok(self.ctx.calladdr.clone())
    }
    fn get_ref_addr(&self) -> KunaResult<Address> {
        Ok(self.ctx.calladdr.clone())
    }
    fn get_instruction_bits(&self, startbit: i32, size: i32) -> KunaResult<u32> {
        let off = self.ctx.state[self.point()].offset;
        self.ctx.get_instruction_bits(startbit, size, off)
    }
    fn get_context_bits(&self, startbit: i32, size: i32) -> KunaResult<u32> {
        self.ctx.get_context_bits(startbit, size)
    }
}

impl SymbolWalkerChange for ParserWalkerChange<'_> {
    fn fetch_context_bytes(&mut self, word: i64, dst: &mut [u8]) -> KunaResult<bool> {
        self.ctx.fetched = true;
        let space = self.ctx.get_cur_space();
        // SLEIGH expressions carry address bits in i64, including the high
        // half of a 64-bit space. Check scaling and the whole byte span.
        let Some(start) = (word as u64).checked_mul(u64::from(space.get_word_size())) else {
            return Ok(false);
        };
        let Some(end) = start.checked_add(dst.len() as u64) else { return Ok(false) };
        if end - 1 > space.get_highest() || self.image.is_some_and(|i| !i.supplied_covers(start, end)) {
            return Ok(false);
        }
        // The checked map may veto a fetch but cannot substitute its bytes
        // for the loader's. Bypass the decoder's sequential read window.
        let addr = Address::new(space, start);
        let mut loader = self.engine.loader.borrow_mut();
        if loader.supplied_bytes(&addr, dst.len() as u32) != Some(true) {
            return Ok(false);
        }
        // Only a windowed loader needs the flat image to avoid changing
        // its read history. Other loaders can select a bank by address.
        if let Some(bytes) = loader.read_window().and_then(|_| loader.shared_bytes()) {
            return Ok(bytes.fill_span(dst, start) == 0);
        }
        loader.load_fill(dst, &addr).map(|()| true)
    }

    fn set_context_word(&mut self, i: i32, val: u32, mask: u32) {
        self.ctx.set_context_word(i, val, mask);
    }
    fn add_commit(&mut self, symbol_id: u32, num: i32, mask: u32, flow: bool) {
        let point = self.point();
        self.ctx.add_commit(symbol_id, num, mask, flow, point);
    }
}

// ---------------------------------------------------------------------------
// Translate / RegisterLookup impls
// ---------------------------------------------------------------------------

impl Sleigh {
    /// (kuna) Install (or clear) the synthetic p-code overlay.
    pub fn set_pcode_overlay(&self, overlay: Option<Rc<crate::kuna_pcodeoverlay::PcodeOverlay>>) {
        *self.kuna_overlay.borrow_mut() = overlay;
    }

    /// (kuna) The installed synthetic p-code overlay, if any.
    pub fn pcode_overlay(&self) -> Option<Rc<crate::kuna_pcodeoverlay::PcodeOverlay>> {
        self.kuna_overlay.borrow().clone()
    }

    /// C++ `Translate::instructionLength`.
    pub fn instruction_length(&self, baseaddr: &Address) -> KunaResult<i32> {
        if let Some(ov) = self.kuna_overlay.borrow().as_ref() {
            if let Some(insn) = ov.get(baseaddr) {
                return Ok(insn.length);
            }
        }
        let pos = self.obtain_context(baseaddr, ParseState::Disassembly)?;
        Ok(pos.get_length())
    }

    /// Decode an instruction's fixed bits and classify its operand handles.
    /// Instruction bits from matching leaves are combined at decode time
    /// before subsequent context changes can affect constructor selection.
    pub fn instruction_mask(&self, baseaddr: &Address) -> KunaResult<InsnMask> {
        let mut bits = kuna_operandmask::PatternBits::default();
        let pos = self.obtain_context_with_match_cache(
            baseaddr,
            ParseState::Pcode,
            false,
            Some(&mut bits),
            None,
        )?;
        let len = pos.get_length();
        if len <= 0 || len > MAX_INSTRUCTION_LEN {
            return Err(KunaError::bad_data(format!(
                "instruction_mask: out-of-range length {len} (cap {MAX_INSTRUCTION_LEN})"
            )));
        }
        let ulen = len as usize;
        let bytes: Vec<u8> = pos.buf[..ulen].to_vec();

        let table = &self.base.symtab;
        let mut fixed = bits.all()[..ulen].to_vec();

        // Operands are the ROOT constructor's, in PRINT ORDER — Ghidra's
        // `opresolve = ct.getOpsPrintOrder()` — because `getOperandValueMask(i)`
        // and `getOpObjects(i)` are both indexed that way. Declaration order
        // put the operands of a `MOV` in the wrong slots and invented an
        // `Address` object for a register operand.
        // Ghidra's `cacheMnemonicState`: start at the root and descend while the
        // constructor is a flow-through wrapper (an x86 REX/prefix shell), so the
        // operands collected are the ACTUAL instruction's, not one hidden wrapper
        // operand. Then `opresolve = ct.getOpsPrintOrder()` — and an empty print
        // order means no operands, never declaration order as a substitute (a
        // substituted order shifts every operand's `(index + 1) * 7777` seed).
        let mut mnemonic_idx = pos.base_state;
        while let Some(ctref) = pos.state[mnemonic_idx].ct {
            let ct = table.get_constructor(ctref)?;
            let index = ct.get_flowthru_index();
            if index < 0 {
                break;
            }
            let Some(&child) = pos.state[mnemonic_idx].resolve.get(index as usize) else { break };
            mnemonic_idx = child;
        }
        let root = &pos.state[mnemonic_idx];
        let mut operands: Vec<OperandView> = Vec::new();
        let pointer = baseaddr.get_space().map_or(8, |space| space.get_addr_size());
        if let Some(ctref) = root.ct {
            let ct = table.get_constructor(ctref)?;
            let slots: Vec<i32> = ct.get_ops_print_order();
            let mut walker = ParserWalker::new(&pos, table, self);
            walker.cur.to_mut().point = Some(mnemonic_idx);
            let mut handles = Vec::new();
            for slot in slots {
                let opid = ct.get_operand(slot)?;
                let opsym = table
                    .find_symbol_by_id(opid)
                    .ok_or_else(|| KunaError::sleigh("instruction_mask: operand undefined"))?;
                let SymbolKind::Operand(op) = opsym.kind() else {
                    return Err(KunaError::sleigh("instruction_mask: not an operand symbol"));
                };
                let claimed = kuna_operandmask::operand_mask(table, &pos, &bits, mnemonic_idx, slot)?;
                let value_mask = claimed[..ulen].to_vec();
                for (fixed, claimed) in fixed.iter_mut().zip(&value_mask) {
                    *fixed &= !claimed;
                }

                collect_operand_handles(&mut walker, slot as usize, &mut handles)?;
                // Ghidra's `getOpType` works from the operand's resolved handle:
                // the operand is a scalar when that handle is a raw constant.
                // Propagate that one decision to every leaf collected below.
                let whole_operand = root
                    .resolve
                    .get(slot as usize)
                    .and_then(|&ci| pos.state[ci].hand.space.as_ref())
                    .is_some_and(|sp| sp.get_type() == spacetype::IPTR_CONSTANT);
                let mut objects = Vec::new();
                for hand in handles.drain(..) {
                    classify_handle_into(&hand, op.is_code_address(), whole_operand, pointer, &mut objects);
                }
                operands.push(OperandView { value_mask, objects });
            }
        }

        Ok(InsnMask { bytes, fixed_mask: fixed, length: len, operands })
    }

    /// C++ `Translate::printAssembly`.
    pub fn print_assembly(
        &self,
        emit: &mut dyn AssemblyEmit,
        baseaddr: &Address,
    ) -> KunaResult<i32> {
        let (mut mnemonic, mut body) = std::mem::take(&mut *self.assembly_buffers.borrow_mut());
        let result = self.print_assembly_into(baseaddr, &mut mnemonic, &mut body);
        if result.is_ok() {
            emit.dump(baseaddr, &mnemonic, &body);
        }
        *self.assembly_buffers.borrow_mut() = (mnemonic, body);
        result
    }

    /// Disassemble into reusable caller-owned strings.
    ///
    /// Both strings are cleared before decoding and again if decoding returns
    /// an error.
    pub fn print_assembly_into(
        &self,
        baseaddr: &Address,
        mnemonic: &mut String,
        body: &mut String,
    ) -> KunaResult<i32> {
        mnemonic.clear();
        body.clear();
        if let Some(ov) = self.kuna_overlay.borrow().as_ref() {
            if let Some(insn) = ov.get(baseaddr) {
                mnemonic.push_str(&insn.mnemonic);
                body.push_str(&insn.body);
                return Ok(insn.length);
            }
        }
        let result = (|| {
            let pos = self.obtain_context(baseaddr, ParseState::Disassembly)?;
            self.render_assembly(&pos, mnemonic, body)?;
            Ok(pos.get_length())
        })();
        if result.is_err() {
            mnemonic.clear();
            body.clear();
        }
        result
    }

    /// (kuna) Disassemble with typed operand pieces. Length, mnemonic and body
    /// are byte-identical to [`Self::print_assembly_into`]; synthetic overlays
    /// and instructions whose operand handles cannot be resolved return the
    /// body as one text piece.
    pub fn print_assembly_structured(&self, baseaddr: &Address) -> KunaResult<StructuredAssembly> {
        if let Some(ov) = self.kuna_overlay.borrow().as_ref() {
            if let Some(insn) = ov.get(baseaddr) {
                return Ok(StructuredAssembly::text_only(
                    insn.length,
                    insn.mnemonic.clone(),
                    insn.body.clone(),
                ));
            }
        }
        // A disassembly-only parse records no handle steps, so ask for them
        // here and keep a handle that will not resolve from failing the text.
        let mut pos = self.checkout_context(baseaddr);
        self.resolve(&mut pos, false, None, true, None)?;
        let length = pos.get_length();
        if self.resolve_handles(&mut pos).is_ok() {
            let table = &self.base.symtab;
            let mut walker = ParserWalker::new(&pos, table, self);
            walker.base_state();
            if let Ok(ct) = walker
                .get_constructor_inner()
                .and_then(|c| table.get_constructor(c))
            {
                let mut mnemonic = String::new();
                if ct.print_mnemonic(&mut mnemonic, &mut walker, table).is_ok() {
                    if let Ok((body, pieces)) = print_body_pieces(ct, &mut walker, table) {
                        return Ok(StructuredAssembly {
                            length,
                            mnemonic,
                            body,
                            pieces,
                        });
                    }
                }
            }
        }
        let (mut mnemonic, mut body) = (String::new(), String::new());
        self.render_assembly(&pos, &mut mnemonic, &mut body)?;
        Ok(StructuredAssembly::text_only(length, mnemonic, body))
    }

    fn render_assembly(
        &self,
        pos: &ParserContext,
        mnemonic: &mut String,
        body: &mut String,
    ) -> KunaResult<()> {
        let table = &self.base.symtab;
        let mut walker = ParserWalker::new(pos, table, self);
        walker.base_state();
        let ct = walker.get_constructor_inner()?;
        table.get_constructor(ct)?.print_mnemonic(mnemonic, &mut walker, table)?;
        table.get_constructor(ct)?.print_body(body, &mut walker, table)
    }

    /// C++ `Translate::oneInstruction`.
    pub fn one_instruction(
        &self,
        emit: &mut dyn PcodeEmit,
        baseaddr: &Address,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(emit, baseaddr, None, None, None)
    }

    pub fn one_instruction_checked(
        &self,
        emit: &mut dyn PcodeEmit,
        baseaddr: &Address,
        image: &dyn ImageBytes,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(emit, baseaddr, Some(image), None, None)
    }

    /// Reuse this instruction's parse only when lifting cannot change the
    /// context or next-instruction address used by the assembly renderer.
    pub fn one_instruction_with_assembly(
        &self,
        pcode: &mut dyn PcodeEmit,
        assembly: &mut dyn AssemblyEmit,
        baseaddr: &Address,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(pcode, baseaddr, None, Some(assembly), None)
    }

    fn check_alignment(&self, addr: &Address) -> KunaResult<()> {
        let alignment = self.base.base.get_alignment();
        // C++ `(baseaddr.getOffset() % alignment) != 0`; clippy prefers the
        // is_multiple_of phrasing (alignment is a small positive int4).
        if alignment != 1 && !addr.get_offset().is_multiple_of(alignment as u64) {
            let mut s = String::new();
            addr.print_raw(&mut s)?;
            return Err(KunaError::unimpl(format!("Instruction address not aligned: {s}"), 0));
        }
        Ok(())
    }

    fn check_mapped_instruction(image: &dyn ImageBytes, addr: &Address, len: i32) -> KunaResult<()> {
        let lo = addr.get_offset();
        let mapped = u64::try_from(len).ok().filter(|&len| len > 0)
            .and_then(|len| lo.checked_add(len))
            .is_some_and(|hi| {
                addr.get_space().is_some_and(|space| hi - 1 <= space.get_highest())
                    && image.mapped_covers(lo, hi)
            });
        if mapped {
            Ok(())
        } else {
            Err(KunaError::data_unavail(format!("Instruction bytes at {lo:#x} are not mapped")))
        }
    }

    fn one_instruction_with_map(
        &self,
        emit: &mut dyn PcodeEmit,
        baseaddr: &Address,
        image: Option<&dyn ImageBytes>,
        assembly: Option<&mut dyn AssemblyEmit>,
        mut reusable: Option<&mut Option<Vec<u32>>>,
    ) -> KunaResult<i32> {
        if let Some(key) = reusable.as_deref_mut() { *key = None; }
        if let Some(ov) = self.kuna_overlay.borrow().as_ref() {
            if let Some(insn) = ov.get(baseaddr) {
                ov.emit(insn, emit, baseaddr);
                if let Some(asm) = assembly {
                    ov.emit_assembly(insn, asm, baseaddr);
                }
                return Ok(insn.length);
            }
        }
        let queries = self.context_queries.get();
        self.check_alignment(baseaddr)?;
        if let Some(image) = image {
            Self::check_mapped_instruction(image, baseaddr, 1)?;
        }
        self.last_commits.borrow_mut().clear();
        let mut pos = self.obtain_context_with_match_cache(
            baseaddr,
            ParseState::Pcode,
            assembly.is_some(),
            None,
            image,
        )?;
        let delayed = pos.get_delay_issues() > 0 || pos.get_delay_slot() > 0;
        let mut issue_commits = None;
        let mut fall_offset = pos.get_length();

        // Resolve all delay-slot contexts up front (the C++ caches them). The
        // vector is parked on the engine between decodes: it holds one entry on
        // every architecture without delay slots, i.e. one heap allocation per
        // instruction of the program.
        let mut contexts: Vec<ResolvedCtx> = std::mem::take(&mut *self.ctx_vec.borrow_mut());
        contexts.clear();
        if delayed {
            let commits = issue_commits.insert(IssueCommits { scope: None, records: &self.last_commits });
            fall_offset = self.resolve_delay_group(&pos, &mut contexts, image, commits)?;
            let naddr = &pos.addr + i64::from(fall_offset);
            pos.set_naddr(naddr);
        } else {
            self.apply_commits(&pos)?;
        }
        let main_addr = pos.addr.clone();
        // Index 0 is the main instruction.
        contexts.insert(0, ResolvedCtx { addr: main_addr, ctx: pos });
        let slot_end = contexts.len();

        let table = &self.base.symtab;
        let const_space = self.const_space();
        let uniq_space = self.unique_space();
        let umask = self.base.unique_allocatemask;
        let mut cache = std::mem::take(&mut *self.pcode_cacher.borrow_mut());
        cache.clear();
        // walker over the main context, baseState
        let mut builder = SleighBuilder {
            // Delayed-call rewrites inspect neighboring operations.
            only_direct_calls: contexts.len() == 1 && emit.only_direct_calls(),
            uniqueoffset: (baseaddr.get_offset() & u64::from(umask)) << 8,
            labelbase: 0,
            labelcount: 0,
            cur: WalkCursor::new(),
            cur_ctx: 0,
            cross_ctx: None,
            next_slot: 1,
            slot_end,
            contexts: &mut contexts,
            image,
            table,
            templates: &self.base.templates,
            engine: self,
            const_space: Rc::clone(&const_space),
            uniq_space,
            uniquemask: umask,
            cache: &mut cache,
        };
        builder.cur.point = Some(builder.contexts[0].ctx.base_state);
        let main_ct = builder.walker().get_constructor_inner()?;
        let handle = table.get_constructor(main_ct)?.get_templ();
        let tpl = handle.map(|h| &self.base.templates[h]);
        match builder.build(tpl, -1) {
            Ok(()) => {}
            Err(KunaError::Unimpl { .. }) => {
                // C++ rethrows with a descriptive message + instruction_length.
                let mut s = String::from("Instruction not implemented in pcode:\n ");
                let current = &builder.contexts[builder.cur_ctx];
                let mut basewalker = ParserWalker::new(&current.ctx, table, self);
                basewalker.base_state();
                let bct = basewalker.get_constructor_inner()?;
                let mut a = String::new();
                current.addr.print_raw(&mut a)?;
                s.push_str(&a);
                s.push_str(": ");
                let mut mon = String::new();
                table.get_constructor(bct)?.print_mnemonic(&mut mon, &mut basewalker, table)?;
                s.push_str(&mon);
                s.push_str("  ");
                let mut bod = String::new();
                table.get_constructor(bct)?.print_body(&mut bod, &mut basewalker, table)?;
                s.push_str(&bod);
                return Err(KunaError::unimpl(s, fall_offset));
            }
            Err(e) => return Err(e),
        }
        let next_slot = builder.next_slot;
        if contexts[0].ctx.get_delay_issues() != 0 && next_slot != slot_end {
            return Err(KunaError::sleigh("Counted delay group was not fully emitted"));
        }
        if delayed {
            kuna_sparctail::finish(&mut cache, &self.base);
            if let Some(code) = baseaddr.get_space().filter(|_| contexts[0].ctx.get_delay_issues() != 0) {
                kuna_issuetarget::finish(&mut cache, code);
            }
        }
        cache.resolve_relatives()?;
        if let Some(commits) = issue_commits {
            commits.commit();
        }
        if delayed && assembly.is_some() {
            // The text of the main instruction ends at its own encoding.
            let main = &mut contexts[0].ctx;
            let naddr = &main.addr + i64::from(main.get_length());
            main.set_naddr(naddr);
        }
        cache.emit(baseaddr, emit);
        *self.pcode_cacher.borrow_mut() = cache;
        let context_free = contexts.len() == 1 && contexts[0].ctx.contextcommit.is_empty()
            && contexts[0].ctx.get_delay_slot() == 0
            && !contexts[0].ctx.fetched
            && contexts[0].ctx.context_end.get() <= contexts[0].ctx.get_length();
        let rendered = assembly.as_ref().and_then(|_| {
            let pos = &contexts[0].ctx;
            if !pos.contextcommit.is_empty() || pos.get_delay_slot() != 0 {
                return None;
            }
            let (mut mnemonic, mut body) = std::mem::take(&mut *self.assembly_buffers.borrow_mut());
            mnemonic.clear();
            body.clear();
            let valid = self.render_assembly(pos, &mut mnemonic, &mut body).is_ok();
            Some((mnemonic, body, valid))
        });
        contexts.clear();
        *self.ctx_vec.borrow_mut() = contexts;
        if let Some(assembly) = assembly {
            match rendered {
                Some((mnemonic, body, valid)) => {
                    if valid { assembly.dump(baseaddr, &mnemonic, &body); }
                    *self.assembly_buffers.borrow_mut() = (mnemonic, body);
                }
                None => { let _ = self.print_assembly(assembly, baseaddr); }
            }
        }
        if context_free && self.context_queries.get() == queries.wrapping_add(1) {
            if let Some(key) = reusable {
                *key = Some(self.cache.borrow()
                    .effective_context(self.context_db.borrow().get_context(baseaddr)).collect());
            }
        }
        Ok(fall_offset)
    }
}

impl RegisterLookup for Sleigh {
    fn get_register(&self, nm: &str) -> KunaResult<VarnodeStorage> {
        let vd = self.base.get_register(nm.as_bytes())?;
        Ok(storage_from_varnode_data(&vd))
    }
    fn get_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> String {
        let name = register_name_from_xref(self.base.get_all_registers(), base, off, size);
        String::from_utf8_lossy(name).into_owned()
    }
    fn get_exact_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> String {
        let name = exact_register_name_from_xref(self.base.get_all_registers(), base, off, size);
        String::from_utf8_lossy(name).into_owned()
    }
}

impl Translate for Sleigh {
    fn translate_base(&self) -> &TranslateBase {
        &self.base.base
    }
    fn translate_base_mut(&mut self) -> &mut TranslateBase {
        &mut self.base.base
    }
    fn initialize(&mut self, _store: &mut DocumentStorage) -> KunaResult<()> {
        // The .sla file is supplied via initialize_from_sla; the DocumentStorage
        // path is the C++ console wiring (not needed for the lift gate).
        Err(KunaError::lowlevel("use Sleigh::initialize_from_sla"))
    }
    fn register_context(&mut self, name: &str, sbit: i32, ebit: i32) {
        let _ = self
            .context_db
            .borrow_mut()
            .register_variable(name.as_bytes(), sbit, ebit);
    }
    fn set_context_default(&mut self, name: &str, val: u32) {
        let _ = self.context_db.borrow_mut().set_variable_default(name.as_bytes(), val);
    }
    fn allow_context_set(&self, val: bool) {
        self.cache.borrow_mut().allow_set(val);
    }
    fn context_scope(&self) -> Option<crate::kuna_contextscope::ContextScope<'_>> {
        Some(crate::kuna_contextscope::ContextScope::new(&self.context_db, &self.cache))
    }
    fn decode_context_scope(&self) -> Option<crate::kuna_contextscope::DecodeContextScope<'_>> {
        Some(crate::kuna_contextscope::DecodeContextScope::new(
            &self.context_db,
            &self.cache,
        ))
    }
    fn set_context_write_mask(&self, word: usize, mask: u32) -> u32 {
        self.cache.borrow_mut().set_write_mask(word, mask)
    }
    fn set_context_read_override(&self, word: usize, mask: u32, value: u32) -> (u32, u32) {
        self.cache.borrow_mut().set_read_override(word, mask, value)
    }
    fn last_context_commits(&self) -> Vec<ContextCommitRecord> {
        self.last_commits.borrow().clone()
    }
    #[allow(clippy::mutable_key_type)]
    fn get_all_registers(&self, reglist: &mut std::collections::BTreeMap<VarnodeData, String>) {
        for (vs, name) in self.base.get_all_registers() {
            reglist.insert(
                crate::translate::varnode_data_from_storage(vs),
                String::from_utf8_lossy(name).into_owned(),
            );
        }
    }
    fn get_user_op_names(&self, res: &mut Vec<String>) {
        for nm in self.base.get_user_op_names() {
            res.push(String::from_utf8_lossy(nm).into_owned());
        }
    }
    fn may_have_delay_slots(&self) -> bool {
        self.base.has_delay_slots()
    }

    fn instruction_length(&self, baseaddr: &Address) -> KunaResult<i32> {
        Sleigh::instruction_length(self, baseaddr)
    }
    fn one_instruction(&self, emit: &mut dyn PcodeEmit, baseaddr: &Address) -> KunaResult<i32> {
        Sleigh::one_instruction(self, emit, baseaddr)
    }
    fn one_instruction_checked(
        &self,
        emit: &mut dyn PcodeEmit,
        baseaddr: &Address,
        image: &dyn ImageBytes,
    ) -> KunaResult<i32> {
        Sleigh::one_instruction_checked(self, emit, baseaddr, image)
    }
    fn print_assembly(&self, emit: &mut dyn AssemblyEmit, baseaddr: &Address) -> KunaResult<i32> {
        Sleigh::print_assembly(self, emit, baseaddr)
    }

    fn one_instruction_with_assembly(
        &self,
        pcode: &mut dyn PcodeEmit,
        assembly: &mut dyn AssemblyEmit,
        baseaddr: &Address,
    ) -> KunaResult<i32> {
        Sleigh::one_instruction_with_assembly(self, pcode, assembly, baseaddr)
    }
    fn one_instruction_checked_reusable(
        &self,
        emit: &mut dyn PcodeEmit,
        addr: &Address,
        image: &dyn ImageBytes,
        context: &mut Option<Vec<u32>>,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(emit, addr, Some(image), None, Some(context))
    }
    fn one_instruction_reusable(
        &self, pcode: &mut dyn PcodeEmit, assembly: &mut dyn AssemblyEmit,
        baseaddr: &Address, context: &mut Option<Vec<u32>>,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(pcode, baseaddr, None, Some(assembly), Some(context))
    }
    fn one_instruction_keyed(
        &self, pcode: &mut dyn PcodeEmit, baseaddr: &Address, context: &mut Option<Vec<u32>>,
    ) -> KunaResult<i32> {
        self.one_instruction_with_map(pcode, baseaddr, None, None, Some(context))
    }

    fn matches_decode_context(&self, addr: &Address, context: &[u32]) -> bool {
        self.cache.borrow().effective_context(self.context_db.borrow().get_context(addr))
            .eq(context.iter().copied())
    }

    fn print_assembly_into(
        &self,
        baseaddr: &Address,
        mnemonic: &mut String,
        body: &mut String,
    ) -> KunaResult<i32> {
        Sleigh::print_assembly_into(self, baseaddr, mnemonic, body)
    }

    fn print_assembly_structured(&self, baseaddr: &Address) -> KunaResult<StructuredAssembly> {
        Sleigh::print_assembly_structured(self, baseaddr)
    }
}
