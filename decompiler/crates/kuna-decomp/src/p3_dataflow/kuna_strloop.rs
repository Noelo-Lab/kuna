//! (kuna `stringcalls`) A string routine a compiler expanded into a byte loop
//! becomes the call it stands for.
//!
//! MSVC expands `strlen`, `wcslen`, `strcmp` and `strcpy` inline as short loops:
//!
//! ```text
//!  strlen(s)                 strcmp(a, b)                  strcpy(d, s)
//!  L: mov  cl, [eax]         L: mov  dl, [eax]             L: mov cl, [eax]
//!     inc  eax                  cmp  dl, [ecx]                mov [edx], cl
//!     test cl, cl               jne  NE                       inc eax
//!     jne  L                    test dl, dl                   inc edx
//!     sub  eax, edx             je   EQ                       test cl, cl
//!                               mov  dl, [eax+1]              jne L
//!                               cmp  dl, [ecx+1]
//!                               jne  NE
//!                               add  eax, 2
//!                               add  ecx, 2
//!                               test dl, dl
//!                               jne  L
//!                           EQ: xor  eax, eax
//!                               jmp  T
//!                           NE: sbb  eax, eax
//!                               or   eax, 1
//!                           T:
//! ```
//!
//! # What is proved
//!
//! The loop is a *chain*: a head entered from one block outside and from the
//! last block of the chain, every other block entered only from the one before
//! it, and every block ending in a branch that either goes on round the loop or
//! leaves. On SSA, after the main loop has settled, the pass declines unless
//!
//! * the chain computes nothing with a side effect (a copy loop: nothing but its
//!   one store) and every value it merges is an induction variable, stepped by a
//!   constant each time round;
//! * every load address is a sum of induction variables and values from before
//!   the loop (not an index the loop widens or masks, which moves in its own
//!   way), and steps by exactly the characters the loop reads each time round, so
//!   the loads visit consecutive characters;
//! * the branches, evaluated for every value of the characters they read, stay in
//!   the loop exactly while a length or copy loop's character is not zero, and
//!   exactly while a compare loop's two characters are equal and not zero.
//!
//! # Lengths and copies
//!
//! The loop runs `n + 1` times for `n = strlen(s)`, where `s` is the first
//! address loaded. `n = strlen(s)` is placed at the top of the block, every
//! induction variable `v` becomes `v0 + n * step`, its value the last time
//! round, the character becomes zero, and the back edge is removed. What the
//! code after the loop makes of the pointer folds from there (`p - (s + 1)` is
//! `n`). A copy loop stores what it loads at an address that steps with the
//! load's; `strcpy(d, s)` takes the place of the store. It is declined when the
//! copy may move a string inside its own buffer, where a forward byte copy is
//! defined and `strcpy` is not: the destination is a known distance below the
//! source, or the distance is not known and
//! [`kuna_strbase`](crate::kuna_strbase) finds one object both may lie in. The
//! slots of the function's own frame heritage
//! guarded the store with are guarded with the call.
//!
//! # Compares
//!
//! `r = strcmp(a, b)` goes in the head, which then leaves for the code that runs
//! when the strings differ, or goes on to the code that runs when they are
//! equal. A value read after the loop is rebuilt from `r`: over every pair of
//! characters the loop can leave with, it must be one constant when they are
//! equal, one when the first is lower and one when it is higher, and those three
//! must be a comparison of `r` with zero, or `0`, `-1` and `1`, which is `r`
//! itself. Microsoft's `strcmp` returns exactly those three values, so under the
//! Windows compiler models `r` stands for them anywhere; elsewhere only where
//! nothing but the sign is read. A value that is none of these (a character, a
//! difference of characters) is followed into the ops that read it, which must
//! each give such a value. A loop whose final pointers are read keeps its loop,
//! and so does one that nothing after it reads: what it was for is not known.
//!
//! The body of a function named for one of these routines keeps its loop: the
//! call would be to itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::kuna_strbase::may_share;
use crate::kuna_stringcalls::is_routine;
use crate::kuna_strlenscan::{compute, eval, PURE};
use crate::op::PcodeOp;
use crate::userop::{BUILTIN_STRCAT, BUILTIN_STRCMP, BUILTIN_STRCPY, BUILTIN_STRLEN, BUILTIN_WCSCPY, BUILTIN_WCSLEN};

/// The most blocks a chain may have: two characters a round, two tests each.
const MAX_CHAIN: usize = 8;

/// (kuna) `ActionStrLoop`: collapse an inlined string loop into the call it
/// stands for (option `stringcalls`).
pub struct ActionStrLoop {
    base: ActionBase,
}

impl ActionStrLoop {
    pub fn new(g: impl Into<String>) -> Self {
        Self { base: ActionBase::new(0, "strloop", g) }
    }
}

impl Action for ActionStrLoop {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist.contains(self.get_group()).then(|| Box::new(Self { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().string_calls {
            return 0;
        }
        let heads: Vec<BlockId> = (0..data.bblocks_get_size()).map(|i| data.bblocks_get_block(i)).collect();
        let mut changed = 0;
        for head in heads {
            let Some(chain) = find_chain(data, head) else { continue };
            let done = if let Some(scan) = match_scan(data, &chain) {
                rewrite_scan(data, &chain, &scan)
            } else if let Some(compare) = match_compare(data, &chain) {
                rewrite_compare(data, &chain, &compare)
            } else {
                continue;
            };
            if done.is_err() {
                break;
            }
            changed += 1;
        }
        self.base.count += changed;
        (changed != 0) as ApplyResult
    }
}

fn op(data: &Funcdata, id: OpId) -> Option<&PcodeOp> {
    data.obank().get(id)
}

fn def(data: &Funcdata, v: VarnodeId) -> Option<&PcodeOp> {
    op(data, data.vbank().get(v)?.get_def()?)
}

fn size(data: &Funcdata, v: VarnodeId) -> Option<i32> {
    data.vbank().get(v).map(|n| n.get_size())
}

pub(crate) fn constant(data: &Funcdata, v: VarnodeId) -> Option<u64> {
    let n = data.vbank().get(v)?;
    n.is_constant().then(|| n.get_offset())
}

fn mask(width: i32) -> u64 {
    if width >= 8 {
        u64::MAX
    } else {
        (1u64 << (8 * width)) - 1
    }
}

// ---------------------------------------------------------------------------
// The chain
// ---------------------------------------------------------------------------

/// A value the head merges, stepped by a constant each time round: its value in
/// the loop, the one it enters with, the step and the width.
#[derive(Clone, Copy)]
struct Induction {
    out: VarnodeId,
    enter: VarnodeId,
    step: u64,
    width: i32,
}

/// One load of the chain: its op, the character it reads and that one's width.
struct Load {
    op: OpId,
    out: VarnodeId,
    addr: Affine,
    width: i32,
}

/// A loop whose blocks follow one another and all leave by a branch.
struct Chain {
    blocks: Vec<BlockId>,
    /// For each block, the edge that stays in the loop and the one that leaves.
    stay: Vec<i32>,
    leave: Vec<i32>,
    inductions: Vec<Induction>,
    loads: Vec<Load>,
    store: Option<OpId>,
    /// The frame locations the store may write, which heritage carries through
    /// the loop with an INDIRECT on it: those INDIRECTs and the head's phis.
    memory: Vec<(OpId, VarnodeId)>,
}

impl Chain {
    fn head(&self) -> BlockId {
        self.blocks[0]
    }
    fn contains(&self, b: BlockId) -> bool {
        self.blocks.contains(&b)
    }
    fn induction(&self, v: VarnodeId) -> Option<&Induction> {
        self.inductions.iter().find(|i| i.out == v)
    }
    /// Is `a` a sum of induction variables and values from before the loop? A
    /// widened or masked index is neither, and moves in its own way.
    fn known(&self, data: &Funcdata, a: &Affine) -> bool {
        a.terms.iter().all(|&(v, _)| {
            self.induction(v).is_some() || !def(data, v).and_then(|d| d.get_parent()).is_some_and(|b| self.contains(b))
        })
    }
    /// How far `a` moves each time round.
    fn step(&self, a: &Affine) -> u64 {
        a.terms.iter().fold(0u64, |sum, &(v, k)| {
            sum.wrapping_add(self.induction(v).map_or(0, |i| i.step.wrapping_mul(k)))
        }) & mask(a.width)
    }
}

/// The chain headed by `head`: every block but the head is entered only from the
/// one before it, and the last returns to the head.
fn find_chain(data: &Funcdata, head: BlockId) -> Option<Chain> {
    let graph = data.bblocks_ref();
    if graph.block(head).size_in() != 2 || graph.block(head).size_out() != 2 {
        return None;
    }
    let blocks = (0..2).find_map(|i| {
        let mut path = vec![graph.block(head).get_in(i)];
        while *path.last()? != head {
            let b = graph.block(*path.last()?);
            if path.len() == MAX_CHAIN || b.size_in() != 1 || b.size_out() != 2 {
                return None;
            }
            path.push(b.get_in(0));
        }
        path.reverse();
        Some(path)
    })?;
    let (mut stay, mut leave) = (Vec::new(), Vec::new());
    for (i, &b) in blocks.iter().enumerate() {
        let next = blocks[(i + 1) % blocks.len()];
        let fb = graph.block(b);
        let on = fb.get_out_index(next);
        if on < 0 || blocks.contains(&fb.get_out(1 - on)) {
            return None;
        }
        stay.push(on);
        leave.push(1 - on);
    }
    let mut chain = Chain { blocks, stay, leave, inductions: Vec::new(), loads: Vec::new(), store: None, memory: Vec::new() };
    let back = graph.block(head).get_in_index(*chain.blocks.last()?);
    let mut phis = Vec::new();
    let mut loads = Vec::new();
    let mut indirects = Vec::new();
    for (i, &b) in chain.blocks.iter().enumerate() {
        for o in data.bb_ops(b) {
            let p = op(data, o)?;
            match p.code() {
                CPUI_CBRANCH => {}
                CPUI_MULTIEQUAL if i == 0 && p.num_input() == 2 => phis.push(o),
                CPUI_LOAD => loads.push(o),
                CPUI_STORE if chain.store.is_none() => chain.store = Some(o),
                CPUI_INDIRECT => indirects.push(o),
                code if PURE.contains(&code) || code == CPUI_PTRSUB || code == CPUI_CAST => {
                    if data.vbank().get(p.get_out()?)?.is_persist() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }
    if loads.is_empty() || loads.len() > MAX_CHAIN {
        return None;
    }
    for o in phis {
        let p = op(data, o)?;
        let (out, enter, next) = (p.get_out()?, p.get_in(1 - back)?, p.get_in(back)?);
        let carried = data.vbank().get(next)?.get_def().filter(|g| indirects.contains(g));
        if let Some(guard) = carried {
            let only = op(data, guard)?.get_in(0) == Some(out) && data.vbank().get(out)?.descend_iter().all(|u| u == guard);
            if !only || chain.store.is_none_or(|s| !indirect_on(data, guard, s)) {
                return None;
            }
            chain.memory.push((guard, out));
            continue;
        }
        let width = size(data, out)?;
        if width > 8 || def(data, enter).and_then(|d| d.get_parent()).is_some_and(|b| chain.contains(b)) {
            return None;
        }
        let step = affine(data, &chain.blocks, next)?;
        match step.terms[..] {
            [(v, 1)] if v == out => chain.inductions.push(Induction { out, enter, step: step.k, width }),
            _ => return None,
        }
    }
    if chain.memory.len() != indirects.len() {
        return None;
    }
    for o in loads {
        let p = op(data, o)?;
        let out = p.get_out()?;
        let addr = affine(data, &chain.blocks, p.get_in(1)?)?;
        if !full_width(data, addr.width) || !chain.known(data, &addr) {
            return None;
        }
        chain.loads.push(Load { op: o, out, addr, width: size(data, out)? });
    }
    Some(chain)
}

/// Is `guard` the INDIRECT of a location across `by`?
pub(crate) fn indirect_on(data: &Funcdata, guard: OpId, by: OpId) -> bool {
    op(data, guard).is_some_and(|p| {
        p.code() == CPUI_INDIRECT
            && p.get_in(1)
                .and_then(|v| data.vbank().get(v))
                .is_some_and(|v| crate::funcdata_varnode::op_iop_decode(v.get_offset()) == by)
    })
}

/// Is `width` that of an address of the default data space, or of a pointer of
/// the compiler spec? A narrower pointer wraps within its own width.
fn full_width(data: &Funcdata, width: i32) -> bool {
    let arch = data.get_arch();
    let Some(space) = arch.manage().get_default_data_space() else { return false };
    let pointer = arch.types().map(|t| t.get_size_of_pointer()).filter(|&p| p > 0);
    space.get_word_size() == 1 && (width >= space.get_addr_size() as i32 || pointer.is_some_and(|p| width >= p))
}

/// A sum of values times constants, plus a constant, modulo its width. The terms
/// are in order and none has a zero factor.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Affine {
    pub(crate) terms: Vec<(VarnodeId, u64)>,
    pub(crate) k: u64,
    width: i32,
}

impl Affine {
    pub(crate) fn width(&self) -> i32 {
        self.width
    }
    fn plus(mut self, other: &Affine, factor: u64) -> Affine {
        for &(v, c) in &other.terms {
            let c = c.wrapping_mul(factor);
            match self.terms.iter_mut().find(|(w, _)| *w == v) {
                Some(t) => t.1 = t.1.wrapping_add(c),
                None => self.terms.push((v, c)),
            }
        }
        self.k = self.k.wrapping_add(other.k.wrapping_mul(factor));
        self.settle()
    }
    /// `self + other`, of one width.
    pub(crate) fn and(self, other: &Affine) -> Option<Affine> {
        (self.width == other.width).then(|| self.plus(other, 1))
    }
    /// `self - other`, of one width.
    pub(crate) fn less(self, other: &Affine) -> Option<Affine> {
        (self.width == other.width).then(|| self.plus(other, u64::MAX))
    }
    /// Are the factors of terms `i` and `j` negations of one another?
    pub(crate) fn opposite(&self, i: usize, j: usize) -> bool {
        self.terms[i].1.wrapping_add(self.terms[j].1) & mask(self.width) == 0
    }
    fn settle(mut self) -> Affine {
        let m = mask(self.width);
        self.k &= m;
        for t in &mut self.terms {
            t.1 &= m;
        }
        self.terms.retain(|t| t.1 != 0);
        self.terms.sort_unstable();
        self
    }
}

/// `v` as a sum over the values merged by the loop's head and those from outside
/// `inside`, following only the ops in `inside`.
fn affine(data: &Funcdata, inside: &[BlockId], v: VarnodeId) -> Option<Affine> {
    affine_in(data, &|d: &PcodeOp| d.get_parent().is_some_and(|b| inside.contains(&b)), v, 0)
}

/// `v` as a sum over values no arithmetic defines.
pub(crate) fn sum_of(data: &Funcdata, v: VarnodeId) -> Option<Affine> {
    affine_in(data, &|_| true, v, 0)
}

fn affine_in(data: &Funcdata, follow: &dyn Fn(&PcodeOp) -> bool, v: VarnodeId, depth: u32) -> Option<Affine> {
    let width = size(data, v)?;
    if width > 8 {
        return None;
    }
    let zero = Affine { terms: Vec::new(), k: 0, width };
    if let Some(k) = constant(data, v) {
        return Some(Affine { k: k & mask(width), ..zero });
    }
    let leaf = Affine { terms: vec![(v, 1)], ..zero.clone() };
    let Some(d) = def(data, v).filter(|d| depth < 16 && follow(d)) else { return Some(leaf) };
    let part = |i: i32| affine_in(data, follow, d.get_in(i)?, depth + 1).filter(|a| a.width == width);
    let fixed = |i: i32| constant(data, d.get_in(i)?);
    Some(match d.code() {
        CPUI_COPY | CPUI_CAST => part(0)?,
        CPUI_INT_ADD | CPUI_PTRSUB => part(0)?.plus(&part(1)?, 1),
        CPUI_INT_SUB => part(0)?.plus(&part(1)?, u64::MAX),
        CPUI_INT_2COMP => zero.plus(&part(0)?, u64::MAX),
        CPUI_PTRADD => part(0)?.plus(&part(1)?, fixed(2)?),
        CPUI_INT_MULT => match (fixed(0), fixed(1)) {
            (_, Some(k)) => zero.plus(&part(0)?, k),
            (Some(k), _) => zero.plus(&part(1)?, k),
            _ => leaf,
        },
        _ => leaf,
    })
}

// ---------------------------------------------------------------------------
// Building
// ---------------------------------------------------------------------------

/// A new op of `code` over `inputs`, placed before `before`, with a fresh output
/// of `size` bytes when `size` is positive.
pub(crate) fn insert(
    data: &mut Funcdata,
    code: OpCode,
    inputs: &[VarnodeId],
    size: i32,
    before: OpId,
) -> KunaResult<Option<VarnodeId>> {
    let at = op(data, before).map(|p| p.get_addr().clone()).ok_or_else(|| KunaError::lowlevel("strloop: stale op"))?;
    let new = data.new_op(inputs.len() as i32, at);
    data.op_set_opcode_code(new, code);
    for (slot, &v) in inputs.iter().enumerate() {
        data.op_set_input(new, v, slot as i32)?;
    }
    let out = if size > 0 { Some(data.new_unique_out(size, new)?) } else { None };
    data.op_insert_before(new, before);
    Ok(out)
}

fn insert_value(data: &mut Funcdata, code: OpCode, inputs: &[VarnodeId], size: i32, before: OpId) -> KunaResult<VarnodeId> {
    insert(data, code, inputs, size, before)?.ok_or_else(|| KunaError::lowlevel("strloop: no output"))
}

/// The value of `a` the first time round, computed before `before`.
fn entering(data: &mut Funcdata, chain: &Chain, a: &Affine, before: OpId) -> KunaResult<VarnodeId> {
    let mut sum = Affine { terms: Vec::new(), k: a.k, width: a.width };
    for &(v, c) in &a.terms {
        let from = chain.induction(v).map_or(v, |i| i.enter);
        let value = affine_in(data, &|d: &PcodeOp| d.code() == CPUI_COPY, from, 0)
            .filter(|e| e.width == a.width)
            .ok_or_else(|| KunaError::lowlevel("strloop: no entering value"))?;
        sum = sum.plus(&value, c);
    }
    // A pointer first, so that the constant and any index are added to it.
    sum.terms.sort_by_key(|&(v, c)| {
        let pointer = data.vbank().get(v).is_some_and(|n| n.get_type().get_metatype() == type_metatype::TYPE_PTR);
        (c != 1, !pointer)
    });
    let mut value = None;
    for (v, c) in sum.terms {
        let part = if c == 1 {
            v
        } else {
            let c = data.new_constant(a.width, c);
            insert_value(data, CPUI_INT_MULT, &[v, c], a.width, before)?
        };
        value = Some(match value {
            None => part,
            Some(so_far) => insert_value(data, CPUI_INT_ADD, &[so_far, part], a.width, before)?,
        });
    }
    match value {
        None => Ok(data.new_constant(a.width, sum.k)),
        Some(v) if sum.k == 0 => Ok(v),
        Some(v) => {
            let k = data.new_constant(a.width, sum.k);
            insert_value(data, CPUI_INT_ADD, &[v, k], a.width, before)
        }
    }
}

/// The first op of `b` that is not a merge.
fn first_op(data: &Funcdata, b: BlockId) -> KunaResult<OpId> {
    data.bb_ops(b)
        .into_iter()
        .find(|&o| op(data, o).is_some_and(|p| p.code() != CPUI_MULTIEQUAL))
        .ok_or_else(|| KunaError::lowlevel("strloop: empty block"))
}

// ---------------------------------------------------------------------------
// Lengths and copies
// ---------------------------------------------------------------------------

/// A loop that runs until it reads a zero character: the character's width and,
/// for a copy, the address stored to.
struct Scan {
    width: i32,
    dest: Option<Affine>,
}

fn match_scan(data: &Funcdata, chain: &Chain) -> Option<Scan> {
    let ([block], [load]) = (&chain.blocks[..], &chain.loads[..]) else { return None };
    let width = load.width;
    if !matches!(width, 1 | 2) || chain.step(&load.addr) != width as u64 {
        return None;
    }
    // The library's wide characters are the compiler model's.
    if width == 2 && data.get_arch().types()?.get_size_of_wchar() != width {
        return None;
    }
    let (length, copy) = if width == 1 { ("strlen", "strcpy") } else { ("wcslen", "wcscpy") };
    if is_routine(data, length) || (chain.store.is_some() && is_routine(data, copy)) {
        return None;
    }
    let tail = op(data, data.bb_op_tail(*block)?)?;
    let on_true = (data.bblocks_ref().block(*block).get_true_out() == chain.head()) != tail.is_boolean_flip();
    let cond = tail.get_in(1)?;
    let stays = |x: u64| eval(data, cond, &[(load.out, x)], &chain.blocks, 0).map(|c| (c != 0) == on_true);
    if !(0..=mask(width)).all(|x| stays(x) == Some(x != 0)) {
        return None;
    }
    let pointer = load.addr.width;
    if chain.inductions.iter().any(|i| i.width > pointer) {
        return None;
    }
    let dest = match chain.store {
        None => None,
        Some(store) => {
            let st = op(data, store)?;
            if copied(data, st.get_in(2)?) != load.out {
                return None;
            }
            let dest = affine(data, &chain.blocks, st.get_in(1)?)?;
            if dest.width != pointer || !chain.known(data, &dest) || chain.step(&dest) != width as u64 {
                return None;
            }
            if may_run_over_itself(data, chain, &dest, &load.addr, width) {
                return None;
            }
            Some(dest)
        }
    };
    Some(Scan { width, dest })
}

/// `v` through the COPYs that define it.
pub(crate) fn copied(data: &Funcdata, mut v: VarnodeId) -> VarnodeId {
    for _ in 0..4 {
        match def(data, v).filter(|d| d.code() == CPUI_COPY).and_then(|d| d.get_in(0)) {
            Some(from) => v = from,
            None => break,
        }
    }
    v
}

/// The value of `a` the first time round as a sum over values no arithmetic
/// defines.
fn origin(data: &Funcdata, chain: &Chain, a: &Affine) -> Option<Affine> {
    let mut sum = Affine { terms: Vec::new(), k: a.k, width: a.width };
    for &(v, c) in &a.terms {
        let from = chain.induction(v).map_or(v, |i| i.enter);
        sum = sum.plus(&sum_of(data, from)?, c);
    }
    Some(sum)
}

/// May a character-by-character copy a known distance from its source end and
/// still have overlapped it, where the loop is defined and `strcpy` is not?
///
/// Not when the destination is the higher: the copy would have written a
/// character that is not zero over the terminator before it read it, so a loop
/// that ends copied fewer characters than the distance. A lower destination is
/// clear when both are in the function's own frame and the string would have to
/// run out of the frame, over the return address, to come round to it. A copy
/// whose distance is not known may when both strings may lie in one object.
fn may_run_over_itself(data: &Funcdata, chain: &Chain, dest: &Affine, source: &Affine, width: i32) -> bool {
    let (Some(to), Some(from)) = (origin(data, chain, dest), origin(data, chain, source)) else { return true };
    let gap = to.clone().plus(&from, u64::MAX);
    if !gap.terms.is_empty() {
        return may_share(data, &to, &from);
    }
    let signed = |k: u64| if from.width >= 8 { k as i64 } else { k as u32 as i32 as i64 };
    let distance = signed(gap.k);
    if distance > 0 {
        return distance % width as i64 != 0;
    }
    let own = |t: &(VarnodeId, u64)| t.1 == 1 && data.vbank().get(t.0).is_some_and(|n| n.is_spacebase() && n.is_input());
    let place = signed(from.k);
    distance == 0 || !matches!(&from.terms[..], [t] if own(t)) || place >= 0 || distance > place
}

/// Is `a` an address built on the function's own stack pointer?
fn in_frame(data: &Funcdata, chain: &Chain, a: &Affine) -> bool {
    origin(data, chain, a).is_none_or(|o| {
        o.terms.iter().any(|&(v, _)| data.vbank().get(v).is_none_or(|n| n.is_spacebase()))
    })
}

fn rewrite_scan(data: &mut Funcdata, chain: &Chain, scan: &Scan) -> KunaResult<()> {
    let head = chain.head();
    let first = first_op(data, head)?;
    let load = &chain.loads[0];
    let pointer = load.addr.width;
    let start = entering(data, chain, &load.addr, first)?;
    // A copy whose loop leaves nothing but the copy needs no length.
    let read_after = data.bb_ops(head).into_iter().filter(|o| !chain.memory.iter().any(|(guard, _)| guard == o)).any(|o| {
        op(data, o).and_then(|p| p.get_out()).and_then(|v| data.vbank().get(v)).is_some_and(|v| {
            !chain.memory.iter().any(|&(_, out)| Some(out) == op(data, o).and_then(|p| p.get_out()))
                && v.descend_iter().any(|u| op(data, u).and_then(|p| p.get_parent()) != Some(head))
        })
    });
    if scan.dest.is_none() || read_after {
        let id = if scan.width == 1 { BUILTIN_STRLEN } else { BUILTIN_WCSLEN };
        let id = data.new_constant(4, id as uintb);
        let length = insert_value(data, CPUI_CALLOTHER, &[id, start], pointer, first)?;
        let uint = data.get_arch().types().and_then(|t| t.get_base(pointer, type_metatype::TYPE_UINT).ok());
        if let (Some(t), Some(n)) = (uint, data.vbank_mut().get_mut(length)) {
            n.update_type(t);
        }
        for i in &chain.inductions {
            last_round(data, i, length, pointer, first)?;
        }
    }
    // The copy itself, in the place of the store and across the same slots.
    if let (Some(dest), Some(store)) = (&scan.dest, chain.store) {
        let own_frame = in_frame(data, chain, dest);
        let to = entering(data, chain, dest, first)?;
        let id = if scan.width == 1 { BUILTIN_STRCPY } else { BUILTIN_WCSCPY };
        let id = data.new_constant(4, id as uintb);
        insert(data, CPUI_CALLOTHER, &[id, to, start], 0, store)?;
        let ops = data.bb_ops(head);
        let call = ops.iter().position(|&o| o == store).and_then(|at| ops.get(at.wrapping_sub(1))).copied();
        let call = call.ok_or_else(|| KunaError::lowlevel("strloop: no call"))?;
        if let Some(p) = data.obank_mut().get_mut(call).filter(|_| own_frame) {
            p.set_additional_flag(crate::op::pcodeop_addlflags::kuna_framebuiltin);
        }
        for &(guard, _) in &chain.memory {
            let iop = data.new_varnode_iop(call);
            data.op_set_input(guard, iop, 1)?;
        }
        data.op_destroy(store);
    }
    data.op_remove_input(load.op, 1);
    data.op_set_opcode_code(load.op, CPUI_COPY);
    let zero = data.new_constant(scan.width, 0);
    data.op_set_input(load.op, zero, 0)?;
    data.remove_branch(head, chain.stay[0])
}

/// Point every read of the induction variable `i` at its value the last time
/// round, after `length` rounds.
fn last_round(data: &mut Funcdata, i: &Induction, length: VarnodeId, pointer: i32, before: OpId) -> KunaResult<()> {
    let readers: Vec<OpId> = data.vbank().get(i.out).map(|v| v.descend_iter().collect()).unwrap_or_default();
    if readers.is_empty() {
        return Ok(());
    }
    let mut rounds = length;
    if i.width < pointer {
        let low = data.new_constant(4, 0);
        rounds = insert_value(data, CPUI_SUBPIECE, &[rounds, low], i.width, before)?;
    }
    if i.step != 1 {
        let step = data.new_constant(i.width, i.step);
        rounds = insert_value(data, CPUI_INT_MULT, &[rounds, step], i.width, before)?;
    }
    let last = insert_value(data, CPUI_INT_ADD, &[i.enter, rounds], i.width, before)?;
    for reader in readers {
        let slots = op(data, reader).map_or(0, |p| p.num_input());
        for slot in 0..slots {
            if op(data, reader).and_then(|p| p.get_in(slot)) == Some(i.out) {
                data.op_set_input(reader, last, slot)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Compares
// ---------------------------------------------------------------------------

/// Which strings a loop exit is taken for, as characters of the first and second
/// string: equal (both zero), the first lower, the first higher.
const EQUAL: usize = 0;
const LOWER: usize = 1;
const HIGHER: usize = 2;

/// The class of the strings whose first different characters, or last, are a pair.
fn class(pair: usize) -> usize {
    match (pair >> 8).cmp(&(pair & 0xff)) {
        std::cmp::Ordering::Equal => EQUAL,
        std::cmp::Ordering::Less => LOWER,
        std::cmp::Ordering::Greater => HIGHER,
    }
}

/// What stands for a value of the loop after it, in terms of the result `r`: a
/// constant, `r` compared with zero, or `r` itself.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Stand {
    Constant(u64),
    /// `r op 0`, or `0 op r` when the flag is set, widened to the reader.
    Test(OpCode, bool),
    Result,
}

/// A value merged after a compare loop, for telling whether two exits agree on it.
#[derive(PartialEq)]
enum Merged {
    Value(VarnodeId),
    Constant(u64),
    Stand(Stand),
}

/// One matched compare loop.
struct Compare {
    /// The addresses of the two strings in the loop's terms.
    first: Affine,
    second: Affine,
    /// For each block, whether its exit is the one for equal strings.
    equal: Vec<bool>,
    /// The block whose exit the strings that fail the head's test leave by.
    other: usize,
    /// Every exit leaves for one block and none is told from the others.
    joined: bool,
    edits: Vec<(OpId, i32, Stand)>,
}

/// The two strings a chain compares: for each load its string and its place
/// among the characters a round reads, the strings' addresses, and the number of
/// characters.
struct Streams {
    place: Vec<(usize, usize)>,
    base: [Affine; 2],
    count: usize,
}

fn streams(chain: &Chain) -> Option<Streams> {
    let lead = &chain.loads[0].addr;
    let other = chain.loads.iter().find(|l| l.addr.terms != lead.terms)?;
    let mut base = [lead.clone(), other.addr.clone()];
    let m = mask(lead.width);
    for l in &chain.loads {
        let s = if l.addr.terms == base[0].terms { 0 } else { 1 };
        if l.width != 1 || l.addr.width != lead.width || l.addr.terms != base[s].terms {
            return None;
        }
        if base[s].k.wrapping_sub(l.addr.k) & m < MAX_CHAIN as u64 {
            base[s].k = l.addr.k;
        }
    }
    let count = chain.step(&base[0]);
    if count == 0 || count > MAX_CHAIN as u64 || chain.step(&base[1]) != count {
        return None;
    }
    let mut seen = [0u32; 2];
    let mut place = Vec::new();
    for l in &chain.loads {
        let s = if l.addr.terms == base[0].terms { 0 } else { 1 };
        let at = l.addr.k.wrapping_sub(base[s].k) & m;
        if at >= count {
            return None;
        }
        seen[s] |= 1 << at;
        place.push((s, at as usize));
    }
    let all = (1u32 << count) - 1;
    (seen == [all, all]).then_some(Streams { place, base, count: count as usize })
}

/// A value for every pair of characters (`x * 256 + y`), and which pair of a
/// round those are, when it depends on one.
#[derive(Clone)]
struct Column {
    pair: Option<usize>,
    values: Rc<[u64]>,
}

const PAIRS: usize = 0x10000;

/// The values of a loop after it, by the exit it was left by.
struct Exits<'a> {
    data: &'a Funcdata,
    chain: &'a Chain,
    streams: &'a Streams,
    /// For each block where its exit goes, the pair its branch tests and the
    /// values of that pair it leaves with.
    target: Vec<BlockId>,
    pair: Vec<usize>,
    leaves: Vec<Vec<bool>>,
    columns: RefCell<HashMap<(VarnodeId, usize), Column>>,
}

impl<'a> Exits<'a> {
    fn new(data: &'a Funcdata, chain: &'a Chain, streams: &'a Streams) -> Self {
        let graph = data.bblocks_ref();
        let target = chain.blocks.iter().zip(&chain.leave).map(|(&b, &e)| graph.block(b).get_out(e)).collect();
        Exits { data, chain, streams, target, pair: Vec::new(), leaves: Vec::new(), columns: RefCell::default() }
    }

    /// Is `b` a block only the loop leads to, that goes on to one other?
    fn arm(&self, b: BlockId) -> bool {
        let fb = self.data.bblocks_ref().block(b);
        fb.size_out() == 1 && (0..fb.size_in()).all(|i| self.chain.contains(fb.get_in(i)))
    }

    /// Is every way into `b` an exit of the loop, or the arm of one?
    fn entered_by_exits(&self, b: BlockId) -> bool {
        let fb = self.data.bblocks_ref().block(b);
        (0..fb.size_in()).all(|i| {
            let from = fb.get_in(i);
            self.chain.contains(from) || (self.target.contains(&from) && self.arm(from))
        })
    }

    /// The edge into `b` the exit of block `exit` arrives by.
    fn edge(&self, exit: usize, b: BlockId) -> Option<i32> {
        let graph = self.data.bblocks_ref();
        let t = self.target[exit];
        let from = if t == b {
            self.chain.blocks[exit]
        } else if self.arm(t) && graph.block(t).get_out(0) == b {
            t
        } else {
            return None;
        };
        Some(graph.block(b).get_in_index(from)).filter(|&slot| slot >= 0)
    }

    /// `v` for every pair of characters, when the loop left by `exit`: computed
    /// from one pair by the ops of the chain and of `extra`, and by merges only
    /// the loop's exits lead to.
    fn column(&self, v: VarnodeId, extra: &[BlockId], exit: usize, depth: u32) -> Option<Column> {
        if let Some(known) = self.columns.borrow().get(&(v, exit)) {
            return Some(known.clone());
        }
        let column = self.compute_column(v, extra, exit, depth)?;
        self.columns.borrow_mut().insert((v, exit), column.clone());
        Some(column)
    }

    fn compute_column(&self, v: VarnodeId, extra: &[BlockId], exit: usize, depth: u32) -> Option<Column> {
        let data = self.data;
        if let Some(i) = self.chain.loads.iter().position(|l| l.out == v) {
            let (string, at) = self.streams.place[i];
            let values = (0..PAIRS as u64).map(|i| if string == 0 { i >> 8 } else { i & 0xff }).collect();
            return Some(Column { pair: Some(at), values });
        }
        let width = size(data, v).filter(|&w| w <= 8 && depth < 24)?;
        if let Some(k) = constant(data, v) {
            return Some(Column { pair: None, values: vec![k & mask(width); PAIRS].into() });
        }
        let d = def(data, v)?;
        let b = d.get_parent()?;
        if d.code() == CPUI_MULTIEQUAL && self.entered_by_exits(b) {
            return self.column(d.get_in(self.edge(exit, b)?)?, extra, exit, depth + 1);
        }
        if !PURE.contains(&d.code()) || !(self.chain.contains(b) || extra.contains(&b)) {
            return None;
        }
        let input = |i: i32| Some((self.column(d.get_in(i)?, extra, exit, depth + 1)?, size(data, d.get_in(i)?)?));
        let (a, wa) = input(0)?;
        let (b, wb) = if d.num_input() > 1 { input(1)? } else { (a.clone(), 1) };
        if a.pair.is_some() && b.pair.is_some() && a.pair != b.pair {
            return None;
        }
        let code = d.code();
        let values: Option<Vec<u64>> =
            a.values.iter().zip(b.values.iter()).map(|(&x, &y)| compute(code, width, (x, wa), (y, wb))).collect();
        Some(Column { pair: a.pair.or(b.pair), values: values?.into() })
    }

    /// `v` after the loop left by the exits of the blocks `by`: its value for
    /// equal strings, for a lower first one and for a higher first one, `None`
    /// where no exit is taken for them. `None` in all when one of the three is
    /// not a single value.
    fn table(&self, v: VarnodeId, extra: &[BlockId], by: &[usize]) -> Option<[Option<u64>; 3]> {
        let mut table = [None; 3];
        let mut agree = true;
        let mut note = |c: usize, got: u64| agree &= *table[c].get_or_insert(got) == got;
        for &b in by {
            let column = self.column(v, extra, b, 0)?;
            let left = self.leaves[b].iter().enumerate().filter(|(_, &l)| l).map(|(i, _)| i);
            match column.pair {
                Some(p) if p == self.pair[b] => left.for_each(|i| note(class(i), column.values[i])),
                // Characters that were equal and not zero when the loop went
                // past them, or no character at all.
                Some(p) if p > self.pair[b] => return None,
                _ => {
                    let mut seen = [false; 3];
                    left.for_each(|i| seen[class(i)] = true);
                    for c in (0..3).filter(|&c| seen[c]) {
                        (1..=0xff).for_each(|x| note(c, column.values[x << 8 | x]));
                    }
                }
            }
        }
        agree.then_some(table)
    }

    /// May the result be read for the value -1, 0 or 1 it stands for?
    fn exact(&self, sign: bool) -> bool {
        sign || self.data.get_arch().string_calls_exact
    }

    /// What stands for a `width`-byte value with this table. `sign` when only
    /// its sign is read.
    fn stand(&self, table: [Option<u64>; 3], width: i32, sign: bool) -> Option<Stand> {
        let [e, l, h] = table;
        let known: Vec<u64> = table.iter().flatten().copied().collect();
        let first = *known.first()?;
        if known.iter().all(|&k| k == first) {
            return Some(Stand::Constant(first));
        }
        let is = |v: Option<u64>, want: u64| v.is_none_or(|k| k == want);
        if known.iter().all(|&k| k <= 1) {
            let tests = [
                ([1, 0, 0], Stand::Test(CPUI_INT_EQUAL, false)),
                ([0, 1, 1], Stand::Test(CPUI_INT_NOTEQUAL, false)),
                ([0, 1, 0], Stand::Test(CPUI_INT_SLESS, false)),
                ([0, 0, 1], Stand::Test(CPUI_INT_SLESS, true)),
                ([1, 1, 0], Stand::Test(CPUI_INT_SLESSEQUAL, false)),
                ([1, 0, 1], Stand::Test(CPUI_INT_SLESSEQUAL, true)),
            ];
            if let Some((_, s)) = tests.into_iter().find(|(t, _)| is(e, t[0]) && is(l, t[1]) && is(h, t[2])) {
                // A 0 or 1 where the first string is never lower is the result.
                let itself = width == 4 && is(l, mask(4)) && self.exact(sign);
                return Some(if itself { Stand::Result } else { s });
            }
        }
        (width == 4 && self.exact(sign) && is(e, 0) && is(l, mask(4)) && is(h, 1)).then_some(Stand::Result)
    }

    /// Is `v` read only by tests of its sign?
    fn only_sign_read(&self, v: VarnodeId) -> bool {
        let width = size(self.data, v).unwrap_or(0);
        let (ones, zero) = (mask(width), 0);
        self.data.vbank().get(v).is_some_and(|n| {
            n.descend_iter().all(|u| {
                let Some(p) = op(self.data, u) else { return false };
                let (Some(a), Some(b)) = (p.get_in(0), p.get_in(1)) else { return false };
                let (k, left) = match (constant(self.data, a), constant(self.data, b)) {
                    (None, Some(k)) => (k, true),
                    (Some(k), None) => (k, false),
                    _ => return false,
                };
                match p.code() {
                    CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL => k == zero,
                    CPUI_INT_SLESS => k == zero || k == if left { 1 } else { ones },
                    CPUI_INT_SLESSEQUAL => k == zero || k == if left { ones } else { 1 },
                    _ => false,
                }
            })
        })
    }

    /// The edits that replace every read after the loop of `v`, a value of the
    /// loop or of a block of `extra`, when the loop left by `by`.
    fn replace(
        &self,
        v: VarnodeId,
        extra: &[BlockId],
        reach: &dyn Fn(BlockId) -> Vec<usize>,
        edits: &mut Vec<(OpId, i32, Stand)>,
        depth: u32,
    ) -> Option<()> {
        let data = self.data;
        let width = size(data, v)?;
        for u in data.vbank().get(v)?.descend_iter() {
            let p = op(data, u)?;
            let b = p.get_parent()?;
            if self.chain.contains(b) {
                continue;
            }
            let merge = p.code() == CPUI_MULTIEQUAL;
            let mut own = Vec::new();
            for slot in (0..p.num_input()).filter(|&i| p.get_in(i) == Some(v)) {
                let from = if merge { data.bblocks_ref().block(b).get_in(slot) } else { b };
                let by = match self.chain.blocks.iter().position(|&c| c == from) {
                    Some(i) => vec![i],
                    None => reach(from),
                };
                let stand = self.table(v, extra, &by).and_then(|t| self.stand(t, width, false));
                own.push((u, slot, stand));
            }
            // What the reader makes of the value is worth more than the value:
            // `-(x < y) | 1` is the result itself.
            let made = if merge { self.entered_by_exits(b) } else { PURE.contains(&p.code()) };
            let deeper = made && depth < 10;
            let mut inner = Vec::new();
            let through = deeper
                && p.get_out().is_some_and(|out| {
                    if stored(data, out) {
                        return false;
                    }
                    let blocks: Vec<BlockId> = extra.iter().copied().chain([b]).collect();
                    self.replace(out, &blocks, reach, &mut inner, depth + 1).is_some()
                });
            if through && !inner.is_empty() {
                edits.append(&mut inner);
            } else if own.iter().all(|(_, _, s)| s.is_some()) {
                edits.extend(own.into_iter().filter_map(|(u, slot, s)| Some((u, slot, s?))));
            } else if !through {
                return None;
            }
        }
        Some(())
    }
}

fn match_compare(data: &Funcdata, chain: &Chain) -> Option<Compare> {
    if chain.store.is_some() || chain.blocks.len() < 2 || chain.loads.len() < 2 || is_routine(data, "strcmp") {
        return None;
    }
    // What the loop writes to a variable in memory is its value the last time
    // round, which the result does not give.
    let writes = |&b: &BlockId| {
        data.bb_ops(b).into_iter().filter_map(|o| op(data, o)?.get_out()).any(|v| stored(data, v))
    };
    if chain.blocks.iter().any(writes) {
        return None;
    }
    let streams = streams(chain)?;
    let graph = data.bblocks_ref();
    let mut exits = Exits::new(data, chain, &streams);
    // Each branch tests one pair of characters, in the order a round reads them.
    let mut stays = Vec::new();
    for (i, &b) in chain.blocks.iter().enumerate() {
        let tail = op(data, data.bb_op_tail(b)?)?;
        let tested = exits.column(tail.get_in(1)?, &[], i, 0)?;
        exits.pair.push(tested.pair?);
        let on_true = graph.block(b).get_true_out() == graph.block(b).get_out(chain.stay[i]);
        stays.push((tested.values, on_true != tail.is_boolean_flip()));
    }
    if !exits.pair.windows(2).all(|w| w[0] <= w[1]) {
        return None;
    }
    // A round goes past a pair exactly when its characters are equal, not zero.
    let mut leaves = vec![vec![false; PAIRS]; chain.blocks.len()];
    for p in 0..streams.count {
        for i in 0..PAIRS {
            let left = (0..chain.blocks.len()).find(|&t| exits.pair[t] == p && (stays[t].0[i] != 0) != stays[t].1);
            if left.is_some() != (class(i) != EQUAL || i == 0) {
                return None;
            }
            if let Some(t) = left {
                leaves[t][i] = true;
            }
        }
    }
    exits.leaves = leaves;
    // An induction variable read after the loop is the place of the difference.
    let outside = |v: VarnodeId| {
        data.vbank().get(v).is_none_or(|n| {
            n.descend_iter().any(|u| !op(data, u).and_then(|p| p.get_parent()).is_some_and(|b| chain.contains(b)))
        })
    };
    if chain.inductions.iter().any(|i| outside(i.out)) {
        return None;
    }
    let targets = exits.target.clone();
    let classes: Vec<[bool; 3]> = (0..chain.blocks.len())
        .map(|b| {
            let mut c = [false; 3];
            (0..PAIRS).filter(|&i| exits.leaves[b][i]).for_each(|i| c[class(i)] = true);
            c
        })
        .collect();
    let never = classes.iter().any(|c| !c.contains(&true));
    let equal: Vec<bool> = classes.iter().map(|c| c[EQUAL]).collect();
    let told_apart = classes.iter().all(|c| !(c[EQUAL] && (c[LOWER] || c[HIGHER])));
    let joined = targets.iter().all(|&t| t == targets[0]);
    let other = equal.iter().position(|&e| e != equal[0]);
    if never || (!joined && (!told_apart || other.is_none())) {
        return None;
    }
    // The exits each block after the loop can be reached from.
    let reached: Vec<Vec<BlockId>> = targets.iter().map(|&t| reachable(data, t, chain.head())).collect();
    let reach = |b: BlockId| (0..reached.len()).filter(|&i| reached[i].contains(&b)).collect::<Vec<_>>();
    let mut edits = Vec::new();
    for &b in &chain.blocks {
        for o in data.bb_ops(b) {
            let Some(out) = op(data, o)?.get_out() else { continue };
            if outside(out) {
                exits.replace(out, &[], &reach, &mut edits, 0)?;
            }
        }
    }
    join_arms(&exits, &reach, &mut edits);
    edits.dedup();
    // With nothing read after it and nothing done on one exit and not another,
    // the loop may have been one that counts how far the strings are the same.
    let returns_nothing = |t: BlockId| {
        graph.block(t).size_out() == 0
            && data.bb_ops(t).into_iter().all(|o| op(data, o).is_some_and(|p| p.code() == CPUI_RETURN && p.num_input() < 2))
    };
    if edits.is_empty() && (joined || targets.iter().all(|&t| returns_nothing(t))) {
        return None;
    }
    // The exits that become one must agree on every value merged where they go.
    let merged = |o: OpId, slot: i32| {
        let edit = edits.iter().rev().find(|&&(u, s, _)| u == o && s == slot).map(|e| e.2);
        match edit {
            Some(Stand::Constant(k)) => Some(Merged::Constant(k)),
            Some(stand) => Some(Merged::Stand(stand)),
            None => {
                let v = op(data, o)?.get_in(slot)?;
                Some(constant(data, v).map_or(Merged::Value(v), Merged::Constant))
            }
        }
    };
    for (i, &t) in targets.iter().enumerate() {
        let lead = if joined { 0 } else { equal.iter().position(|&e| e == equal[i])? };
        if targets[lead] != t {
            return None;
        }
        let (from, to) = (graph.block(t).get_in_index(chain.blocks[i]), graph.block(t).get_in_index(chain.blocks[lead]));
        let merges = data.bb_ops(t).into_iter().filter(|&o| op(data, o).is_some_and(|p| p.code() == CPUI_MULTIEQUAL));
        for o in merges {
            if op(data, o)?.get_out().is_some_and(|v| unread(data, v, &edits, 0)) {
                continue;
            }
            if merged(o, from)? != merged(o, to)? {
                return None;
            }
        }
    }
    let [first, second] = streams.base.clone();
    Some(Compare { first, second, equal, other: other.unwrap_or(0), joined, edits })
}

/// Is `v` a variable in memory, which its op writes whether or not it is read?
fn stored(data: &Funcdata, v: VarnodeId) -> bool {
    data.vbank().get(v).is_none_or(|n| n.is_persist() || n.is_addr_tied() || n.is_auto_live())
}

/// Is every read of `v` edited, or by an op whose own value is then unread?
fn unread(data: &Funcdata, v: VarnodeId, edits: &[(OpId, i32, Stand)], depth: u32) -> bool {
    let Some(n) = data.vbank().get(v).filter(|_| depth < 12) else { return false };
    n.descend_iter().all(|u| {
        let Some(p) = op(data, u) else { return false };
        let edited = (0..p.num_input())
            .filter(|&slot| p.get_in(slot) == Some(v))
            .all(|slot| edits.iter().any(|&(reader, s, _)| reader == u && s == slot));
        let made = PURE.contains(&p.code()) || p.code() == CPUI_MULTIEQUAL;
        edited || (made && p.get_out().is_some_and(|out| !stored(data, out) && unread(data, out, edits, depth + 1)))
    })
}

/// The blocks `from` leads to without going through `stop`, itself included.
fn reachable(data: &Funcdata, from: BlockId, stop: BlockId) -> Vec<BlockId> {
    let graph = data.bblocks_ref();
    let mut seen = vec![from];
    let mut next = 0;
    while next < seen.len() {
        let b = graph.block(seen[next]);
        next += 1;
        for i in 0..b.size_out() {
            let to = b.get_out(i);
            if to != stop && !seen.contains(&to) {
                seen.push(to);
            }
        }
    }
    seen
}

/// Where the code for equal strings and the code for strings that differ meet
/// after computing one value each (`xor eax, eax` and `sbb eax, eax; or eax, 1`),
/// the merged value is one of the result.
fn join_arms(
    exits: &Exits,
    reach: &dyn Fn(BlockId) -> Vec<usize>,
    edits: &mut Vec<(OpId, i32, Stand)>,
) {
    let data = exits.data;
    let graph = data.bblocks_ref();
    let mut meets: Vec<BlockId> = Vec::new();
    for &t in &exits.target {
        for m in [Some(t), exits.arm(t).then(|| graph.block(t).get_out(0))].into_iter().flatten() {
            if !meets.contains(&m) {
                meets.push(m);
            }
        }
    }
    for meet in meets {
        for o in data.bb_ops(meet) {
            let Some(p) = op(data, o).filter(|p| p.code() == CPUI_MULTIEQUAL) else { continue };
            let Some(out) = p.get_out() else { continue };
            let mut table = [None; 3];
            let mut slots = Vec::new();
            let mut agree = true;
            for slot in 0..p.num_input() {
                let from = graph.block(meet).get_in(slot);
                let (by, extra) = match exits.chain.blocks.iter().position(|&c| c == from) {
                    Some(i) => (vec![i], vec![]),
                    None if exits.target.contains(&from) && exits.arm(from) => (reach(from), vec![from]),
                    None => continue,
                };
                let Some(t) = p.get_in(slot).and_then(|v| exits.table(v, &extra, &by)) else {
                    agree = false;
                    break;
                };
                for (had, got) in table.iter_mut().zip(t) {
                    if let (Some(a), Some(b)) = (*had, got) {
                        agree &= a == b;
                    }
                    *had = had.or(got);
                }
                slots.push(slot);
            }
            if !agree || slots.len() < 2 || table.contains(&None) {
                continue;
            }
            let Some(width) = size(data, out) else { continue };
            let Some(stand) = exits.stand(table, width, exits.only_sign_read(out)) else { continue };
            if matches!(stand, Stand::Constant(_)) {
                continue;
            }
            edits.retain(|&(u, slot, _)| u != o || !slots.contains(&slot));
            edits.extend(slots.into_iter().map(|slot| (o, slot, stand)));
        }
    }
}

fn rewrite_compare(data: &mut Funcdata, chain: &Chain, c: &Compare) -> KunaResult<()> {
    let head = chain.head();
    let tail = data.bb_op_tail(head).ok_or_else(|| KunaError::lowlevel("strloop: empty head"))?;
    let first = first_op(data, head)?;
    let a = entering(data, chain, &c.first, first)?;
    let b = entering(data, chain, &c.second, first)?;
    let id = data.new_constant(4, BUILTIN_STRCMP as uintb);
    let result = insert_value(data, CPUI_CALLOTHER, &[id, a, b], 4, first)?;
    let int = data.get_arch().types().and_then(|t| t.get_base(4, type_metatype::TYPE_INT).ok());
    if let (Some(t), Some(n)) = (int, data.vbank_mut().get_mut(result)) {
        n.update_type(t);
    }
    let mut tests: Vec<(Stand, VarnodeId)> = Vec::new();
    for &(reader, slot, stand) in &c.edits {
        let value = match stand {
            Stand::Result => result,
            Stand::Constant(k) => {
                let width = op(data, reader).and_then(|p| p.get_in(slot)).and_then(|v| size(data, v)).unwrap_or(1);
                data.new_constant(width, k)
            }
            Stand::Test(code, reversed) => match tests.iter().find(|(s, _)| *s == stand) {
                Some(&(_, v)) => v,
                None => {
                    let zero = data.new_constant(4, 0);
                    let inputs = if reversed { [zero, result] } else { [result, zero] };
                    let v = insert_value(data, code, &inputs, 1, tail)?;
                    tests.push((stand, v));
                    v
                }
            },
        };
        let width = op(data, reader).and_then(|p| p.get_in(slot)).and_then(|v| size(data, v)).unwrap_or(1);
        let value = if matches!(stand, Stand::Test(..)) && width > 1 {
            insert_value(data, CPUI_INT_ZEXT, &[value], width, tail)?
        } else {
            value
        };
        data.op_set_input(reader, value, slot)?;
    }
    if c.joined {
        return data.remove_branch(head, chain.stay[0]);
    }
    // The head leaves for its own exit, and the block with the other kind of
    // exit takes it whenever the head does not; those between never leave.
    let flip = op(data, tail).is_some_and(|p| p.is_boolean_flip());
    let leaves_on_true = (data.bblocks_ref().block(head).get_true_out()
        == data.bblocks_ref().block(head).get_out(chain.leave[0]))
        != flip;
    let code = if c.equal[0] == leaves_on_true { CPUI_INT_EQUAL } else { CPUI_INT_NOTEQUAL };
    let zero = data.new_constant(4, 0);
    let differ = insert_value(data, code, &[result, zero], 1, tail)?;
    data.op_set_input(tail, differ, 1)?;
    for i in 1..c.other {
        data.remove_branch(chain.blocks[i], chain.leave[i])?;
    }
    data.remove_branch(chain.blocks[c.other], chain.stay[c.other])
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// The builtin a CALLOTHER names, when it is one this option places.
fn builtin(data: &Funcdata, op_id: OpId) -> Option<u32> {
    let id = constant(data, op(data, op_id)?.get_in(0)?)? as u32;
    [BUILTIN_STRCMP, BUILTIN_STRCPY, BUILTIN_STRCAT, BUILTIN_WCSLEN, BUILTIN_WCSCPY].contains(&id).then_some(id)
}

/// Where in the function's own frame each string a library call is given starts,
/// and the width of its characters. The call reads on from there, so the slot is
/// the start of an array, as the loop that stepped through it showed.
pub(crate) fn frame_strings(data: &Funcdata) -> Vec<(u64, i32)> {
    if !data.get_arch().string_calls {
        return Vec::new();
    }
    let mut strings = Vec::new();
    for call in data.obank().iter_code(CPUI_CALLOTHER) {
        let Some(p) = op(data, call).filter(|p| !p.is_dead()) else { continue };
        let id = p.get_in(0).and_then(|v| constant(data, v)).unwrap_or(0) as u32;
        let width = match id {
            BUILTIN_STRLEN | BUILTIN_STRCMP | BUILTIN_STRCPY | BUILTIN_STRCAT => 1,
            BUILTIN_WCSLEN | BUILTIN_WCSCPY => 2,
            _ => continue,
        };
        let operands = (1..p.num_input().min(3)).filter_map(|slot| p.get_in(slot));
        strings.extend(operands.filter_map(|v| Some((crate::kuna_repstring::frame_base(data, v)?, width))));
    }
    strings
}

/// Let the characters stored or read one by one after the first of a wide string
/// in the frame join its array. The layout joins no two integer types, so a
/// `short` beside a `wchar_t` would stay a variable of its own: each one that
/// follows the start of an array of two-byte characters without a gap is given
/// no type. The array of a string a call is given reaches as far as they do, or
/// to the next address taken. The address of its second character, where the
/// compiler starts to count its length, is no start of an array of bytes.
pub(crate) fn join_wide(data: &Funcdata, state: &mut crate::varmap::MapState) {
    use crate::varmap::RangeType;
    let Some(element) = data.get_arch().types().and_then(|t| t.get_base(2, type_metatype::TYPE_UNKNOWN).ok()) else { return };
    let integer = |t: &Datatype| t.get_size() == 2 && matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT);
    let hints = state.hints_mut();
    let mut starts: Vec<(u64, bool)> = frame_strings(data).into_iter().filter(|s| s.1 == 2).map(|s| (s.0, true)).collect();
    let wide = |h: &&crate::varmap::RangeHint| h.range_type == RangeType::Open && integer(&h.type_) && h.type_.is_char_print();
    starts.extend(hints.iter().filter(wide).map(|h| (h.start, false)));
    for (start, string) in starts {
        let follows = |i: &i32| {
            let here = || hints.iter().filter(|h| h.start == start.wrapping_add(2 * *i as u64));
            here().any(|h| h.size == 2 && h.range_type == RangeType::Fixed && !h.is_type_lock())
                && !(string && *i > 1 && here().any(|h| h.range_type == RangeType::Open))
        };
        let last = (1..i32::MAX).take_while(follows).count() as i32;
        for hint in hints.iter_mut().filter(|h| !h.is_type_lock()) {
            let ahead = hint.start.wrapping_sub(start);
            if ahead % 2 != 0 || ahead > 2 * last as u64 {
                continue;
            }
            match hint.range_type {
                RangeType::Open if string && ahead == 0 && hint.size == 2 => hint.highind = hint.highind.max(last),
                RangeType::Open if string && ahead == 2 && hint.size == 1 && hint.type_.get_metatype() == type_metatype::TYPE_UNKNOWN => {
                    hint.type_ = Rc::clone(&element);
                    hint.size = 2;
                    hint.highind = hint.highind.div_euclid(2);
                }
                RangeType::Fixed if ahead > 0 && hint.size == 2 && integer(&hint.type_) => hint.type_ = Rc::clone(&element),
                _ => {}
            }
        }
    }
}

/// The type of a string operand: a pointer to its character.
pub(crate) fn input_type(data: &Funcdata, op_id: OpId, slot: i32) -> Option<Rc<Datatype>> {
    let id = builtin(data, op_id)?;
    if slot < 1 {
        return None;
    }
    let arch = data.get_arch();
    let types = arch.types()?;
    let width = if matches!(id, BUILTIN_WCSLEN | BUILTIN_WCSCPY) { 2 } else { 1 };
    let word = arch.manage().get_default_data_space().map(|s| s.get_word_size()).unwrap_or(1);
    let pointer = size(data, op(data, op_id)?.get_in(slot)?)?;
    types.get_type_pointer(pointer, types.get_type_char(width).ok()?, word).ok()
}

/// The type of a result: a signed integer for a compare, an unsigned length.
pub(crate) fn output_type(data: &Funcdata, op_id: OpId) -> Option<Rc<Datatype>> {
    let kind = match builtin(data, op_id)? {
        BUILTIN_STRCMP => type_metatype::TYPE_INT,
        BUILTIN_WCSLEN => type_metatype::TYPE_UINT,
        _ => return None,
    };
    let width = size(data, op(data, op_id)?.get_out()?)?;
    data.get_arch().types()?.get_base(width, kind).ok()
}

#[cfg(test)]
#[path = "kuna_strloop/tests.rs"]
mod tests;
