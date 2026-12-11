//! (kuna `boolbranch tree`) A statement tail of an optimized function that
//! only tests and returns 1, 0 or a 0/1 value prints as one `return` of an
//! `&&`/`||` expression.
//!
//! An optimizing compiler shares and duplicates return blocks freely, so
//! `return a && b;` reaches the structurer as `if (!a) return 0; if (b) return
//! 1; return 0;` and `return p && p->n == 3;` as `if (!p) return 0; return
//! p->n == 3;`.  [`run`] reads every statement list, flattened as printed
//! (nested lists and the statements of a condition list opened), from its
//! end: the last statement and each guard before it whose clause returns, and
//! an `if`/`else` whose arms both return, form a decision tree over the
//! guards' tests whose leaves return a constant 0 or 1, or a truth value (a
//! comparison's or Boolean operator's result, [`boolean`]).  The tree folds bottom up: a test whose false arm
//! returns 0 is `c && T`, whose false arm returns 1 is `!c || T`, whose true arm
//! returns 1 is `c || F`, whose true arm returns 0 is `!c && F`.  The fold
//! evaluates exactly the tests a path of the tree evaluates, in the same order,
//! and C's `&&`, `||` and `!` yield 0 or 1, so the returned value is the one the
//! leaves gave.  A test whose arms both return values, or both the same
//! constant, does not fold.  The result must have two operands or more: a lone
//! test returning 1 or 0 keeps its `if`, as the source usually wrote it.
//!
//! Every test must print nothing but its test (no comma expression), except
//! that the statements in front of the tail's first test stay statements in
//! front of the return; every block must be unlabelled and no goto may name
//! one.  The print tree is
//! edited: the tests are negated in place and joined by new conditions, a
//! returned value's leaf becomes the last operand (flagged [`F_BOOL_VALUE`]),
//! and the first `if` of the tail is flagged [`F_BOOL_RET`] over the new
//! condition and one of the constant returns, which the printer emits as
//! `return <condition>;`.

use kuna_base::types::uint4;
use kuna_num::opcodes::OpCode;

use crate::block::{block_flags, BlockKind, BlockType, FlowBlock};
use crate::context::{BlockId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_tailform::{self as tf, RetKey};

use super::{quiet_leaf, F_BOOL_RET, F_BOOL_RET_NOT, F_BOOL_VALUE, MAX_DEPTH};

/// Bound on the tails folded in one function.
const MAX_EDITS: usize = 64;

/// A decision tree read off the print tree.
enum Tree {
    /// A leaf returning the constant 0 or 1 (`true` for 1).
    K(bool, BlockId),
    /// A leaf returning a 0/1 value.
    Val(BlockId),
    /// `if (cond) then else other`.
    Test { cond: BlockId, then: Box<Tree>, other: Box<Tree> },
}

/// The folded expression.
enum Ex {
    /// A test, negated when `true`.
    Leaf(BlockId, bool),
    Val(BlockId),
    And(Box<Ex>, Box<Ex>),
    Or(Box<Ex>, Box<Ex>),
}

enum Folded {
    K(bool),
    E(Ex),
}

pub(super) fn run(data: &mut Funcdata) -> usize {
    let Some(top) = tf::top_container(data) else { return 0 };
    let refs = tf::goto_refs(data);
    let mut edits = 0;
    let mut stack = vec![top];
    while let Some(b) = stack.pop() {
        if edits >= MAX_EDITS || !data.sblocks_ref().arena.contains_key(b) {
            continue;
        }
        let ty = data.sblocks_ref().block(b).get_type();
        let kids: Vec<BlockId> = data.sblocks_ref().block(b).get_list().to_vec();
        let mut folded_from = kids.len();
        if matches!(ty, BlockType::Ls | BlockType::Graph) {
            if let Some(site) = find(data, &refs, &kids, true) {
                folded_from = site.top;
                apply(data, b, &kids, site);
                edits += 1;
            }
        } else if ty == BlockType::If && kids.len() == 3 && data.sblocks_ref().block(b).get_if_goto_target().is_none() {
            // An `if`/`else` that is a statement on its own (an arm or a loop
            // body), not in a list.
            let parent = data.sblocks_ref().block(b).get_parent();
            let alone = parent.is_some_and(|p| {
                let pb = data.sblocks_ref().block(p);
                !matches!(pb.get_type(), BlockType::Ls | BlockType::Graph | BlockType::Condition)
                    && pb.get_list().first() != Some(&b)
            });
            if alone {
                if let Some(site) = find(data, &refs, &[b], false) {
                    apply(data, b, &[b], site);
                    edits += 1;
                    continue;
                }
            }
        }
        if ty == BlockType::Condition {
            continue;
        }
        let head = matches!(ty, BlockType::If | BlockType::WhileDo | BlockType::Switch);
        for (i, &c) in kids.iter().enumerate().take(folded_from) {
            if !(head && i == 0) {
                stack.push(c);
            }
        }
    }
    edits
}

/// A statement of a flattened list, the index of the list element it came
/// from, and, for an `if`, the test its condition list ends in.
#[derive(Clone, Copy)]
struct Item {
    b: BlockId,
    top: usize,
    cond: Option<BlockId>,
}

/// Open lists and the condition lists of `if`s into one statement sequence,
/// as the printer prints them (a condition list's statements print before its
/// `if`).  Records the opened containers in `shells`.  Declines a container
/// that carries a label, a goto or a goto's target.
fn flatten(
    data: &Funcdata,
    refs: &[BlockId],
    b: BlockId,
    top: usize,
    out: &mut Vec<Item>,
    shells: &mut Vec<(usize, BlockId)>,
    depth: u32,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let g = data.sblocks_ref();
    let opened = |c: BlockId| !refs.contains(&c) && !tf::labelled(data, c) && g.block(c).get_flags() & HELD == 0;
    match g.block(b).get_type() {
        BlockType::Ls | BlockType::Graph => {
            if !opened(b) {
                return false;
            }
            shells.push((top, b));
            g.block(b).get_list().iter().all(|&c| flatten(data, refs, c, top, out, shells, depth + 1))
        }
        BlockType::If => {
            let mut c = g.block(b).get_block(0);
            while matches!(g.block(c).get_type(), BlockType::Ls | BlockType::Graph) && g.block(c).get_size() > 0 {
                if !opened(c) {
                    return false;
                }
                shells.push((top, c));
                let l = g.block(c).get_list();
                for &p in &l[..l.len() - 1] {
                    if !flatten(data, refs, p, top, out, shells, depth + 1) {
                        return false;
                    }
                }
                c = l[l.len() - 1];
            }
            out.push(Item { b, top, cond: Some(c) });
            true
        }
        _ => {
            out.push(Item { b, top, cond: None });
            true
        }
    }
}

/// Container flags that keep a list in place (`tf::materialize`).
const HELD: uint4 = block_flags::f_goto_goto
    | block_flags::f_break_goto
    | block_flags::f_continue_goto
    | block_flags::f_unstructured_targ
    | block_flags::f_interior_gotoout
    | block_flags::f_interior_gotoin
    | block_flags::f_label_bumpup;

/// A foldable tail.
struct Site {
    ex: Ex,
    /// The list element the tail starts in.
    top: usize,
    /// The folded `if`.
    head: BlockId,
    /// The constant return leaf it keeps.
    ret: BlockId,
    /// Statements of the element `top` in front of the tail, which the
    /// flattening moved out of containers; they stay, in order, in front of
    /// the folded `if`.
    hoist: Vec<Item>,
    /// The tests, which survive into the new condition.
    tests: Vec<BlockId>,
    /// Containers the flattening opened in `list[top..]`.
    shells: Vec<BlockId>,
}

/// The tail of `list`, flattened as printed, that folds into two operands or
/// more, starting at its earliest `if` that does.  `hoist`: statements may
/// stay in front of it (`list` is a list).
fn find(data: &Funcdata, refs: &[BlockId], list: &[BlockId], hoist: bool) -> Option<Site> {
    let mut flat = Vec::new();
    let mut shells = Vec::new();
    for (top, &b) in list.iter().enumerate() {
        let (n, s) = (flat.len(), shells.len());
        if refs.contains(&b) || !flatten(data, refs, b, top, &mut flat, &mut shells, 0) {
            // An element that does not open is one opaque statement.
            flat.truncate(n);
            shells.truncate(s);
            flat.push(Item { b, top, cond: None });
        }
    }
    if !hoist && flat.first().map(|x| x.b) != Some(list[0]) {
        return None;
    }
    // Only `if`s stand in front of the final statement.
    let last = flat.len().checked_sub(1)?;
    let mut start = last;
    while start > 0 && flat[start - 1].cond.is_some() {
        start -= 1;
    }
    if !hoist && start > 0 {
        return None;
    }
    for j in start..=last {
        if flat[j].cond.is_none() {
            continue;
        }
        let mut sc = Scan { data, refs, lead: true };
        let Some(t) = sc.seq(&flat[j..], 0) else { continue };
        let Some(ret) = const_leaf(data, &t) else { continue };
        let Some(Folded::E(ex)) = fold(data, &t) else { continue };
        if operands(data, &ex) < 2 {
            continue;
        }
        let mut tests = Vec::new();
        collect_tests(&t, &mut tests);
        let top = flat[j].top;
        let hoist: Vec<Item> = flat[..j].iter().copied().filter(|x| x.top == top).collect();
        let shells = shells.iter().filter(|&&(t, _)| t >= top).map(|&(_, s)| s).collect();
        return Some(Site { ex, top, head: flat[j].b, ret, hoist, tests, shells });
    }
    None
}

/// Reading state: goto targets, and whether the next test read is the tail's
/// first, whose leaf may print statements before its test.
struct Scan<'a> {
    data: &'a Funcdata,
    refs: &'a [BlockId],
    lead: bool,
}

impl Scan<'_> {
    /// The decision tree of a flattened statement list every path of which
    /// returns: the last statement returns, every earlier one is a guard whose
    /// clause returns.
    fn seq(&mut self, flat: &[Item], depth: u32) -> Option<Tree> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (&last, guards) = flat.split_last()?;
        // Read in source order so the first test is the one that may lead.
        let mut heads = Vec::with_capacity(guards.len());
        for &x in guards {
            let cond = x.cond?;
            if !tf::plain_if(self.data, x.b) || self.refs.contains(&x.b) || tf::labelled(self.data, x.b) {
                return None;
            }
            let clause = self.data.sblocks_ref().block(x.b).get_block(1);
            let cond = self.test(cond)?;
            let then = self.arm(clause, depth + 1)?;
            heads.push((cond, then));
        }
        let mut acc = self.item(last, depth + 1)?;
        for (cond, then) in heads.into_iter().rev() {
            acc = Tree::Test { cond, then: Box::new(then), other: Box::new(acc) };
        }
        Some(acc)
    }

    /// The decision tree of a statement every path of which returns.
    fn arm(&mut self, b: BlockId, depth: u32) -> Option<Tree> {
        if depth > MAX_DEPTH || self.refs.contains(&b) {
            return None;
        }
        let mut flat = Vec::new();
        let mut shells = Vec::new();
        if !flatten(self.data, self.refs, b, 0, &mut flat, &mut shells, 0) {
            return None;
        }
        self.seq(&flat, depth + 1)
    }

    fn item(&mut self, x: Item, depth: u32) -> Option<Tree> {
        let blk = self.data.sblocks_ref().block(x.b);
        match blk.get_type() {
            BlockType::If if blk.get_size() == 3 && blk.get_if_goto_target().is_none() => {
                if self.refs.contains(&x.b) || tf::labelled(self.data, x.b) {
                    return None;
                }
                let (a, e) = (blk.get_block(1), blk.get_block(2));
                let cond = self.test(x.cond?)?;
                let then = self.arm(a, depth + 1)?;
                let other = self.arm(e, depth + 1)?;
                Some(Tree::Test { cond, then: Box::new(then), other: Box::new(other) })
            }
            BlockType::Copy => {
                self.lead = false;
                ret_leaf(self.data, x.b)
            }
            _ => None,
        }
    }

    /// Whether `c` is a test that prints nothing but its test (the tail's
    /// first may print statements before it): a leaf, or a folded `&&`/`||`
    /// chain of leaves, unlabelled and named by no goto.
    fn test(&mut self, c: BlockId) -> Option<BlockId> {
        let lead = std::mem::replace(&mut self.lead, false);
        walk(self.data, self.refs, c, lead, 0).then_some(c)
    }
}

/// Whether `c` is a chain of quiet leaves; `lead` lets the first leaf print
/// statements before its test.
fn walk(data: &Funcdata, refs: &[BlockId], c: BlockId, lead: bool, depth: u32) -> bool {
    if depth > MAX_DEPTH || refs.contains(&c) {
        return false;
    }
    let g = data.sblocks_ref();
    match g.block(c).get_type() {
        BlockType::Condition => {
            g.block(c).get_size() == 2
                && walk(data, refs, g.block(c).get_block(0), lead, depth + 1)
                && walk(data, refs, g.block(c).get_block(1), false, depth + 1)
        }
        BlockType::Copy => !tf::labelled(data, c) && (quiet_leaf(data, c) || (lead && branch_leaf(data, c))),
        _ => false,
    }
}

/// A leaf ending in a `CBRANCH`.
fn branch_leaf(data: &Funcdata, c: BlockId) -> bool {
    let Some(bb) = data.sblocks_ref().block(c).get_copy() else { return false };
    data.bb_op_tail(bb).and_then(|t| data.obank().get(t)).is_some_and(|o| o.code() == OpCode::CPUI_CBRANCH)
}

fn collect_tests(t: &Tree, out: &mut Vec<BlockId>) {
    if let Tree::Test { cond, then, other } = t {
        out.push(*cond);
        collect_tests(then, out);
        collect_tests(other, out);
    }
}

/// A leaf that prints only `return K;` with K 0 or 1, or `return v;` with `v`
/// a truth value ([`boolean`]).
fn ret_leaf(data: &Funcdata, b: BlockId) -> Option<Tree> {
    // A return `tailform` skips (the function's final return repeats it) is
    // still a return of its constant.
    let flags = data.sblocks_ref().block(b).get_flags();
    if flags & F_BOOL_VALUE != 0 {
        return None;
    }
    match tf::bare_return(data, b)? {
        RetKey::Const(_, k) if k <= 1 => Some(Tree::K(k == 1, b)),
        RetKey::Vn(vn) if flags & tf::F_RET_SKIP == 0 => boolean(data, vn).then_some(Tree::Val(b)),
        _ => None,
    }
}

/// Whether `vn` is 0 or 1 (its non-zero mask is at most 1) and computed by a
/// comparison or a Boolean operator, perhaps copied or zero-extended: a value
/// the source wrote as a truth value, not one bit of a word (`(m >> x) & 1`,
/// the bit test a compiler lowers a `switch` to).
fn boolean(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut vn = vn;
    for _ in 0..4 {
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.get_nz_mask() > 1 {
            return false;
        }
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => match def.get_in(0) {
                Some(x) => vn = x,
                None => return false,
            },
            OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
            | OpCode::CPUI_INT_CARRY
            | OpCode::CPUI_INT_SCARRY
            | OpCode::CPUI_INT_SBORROW
            | OpCode::CPUI_FLOAT_EQUAL
            | OpCode::CPUI_FLOAT_NOTEQUAL
            | OpCode::CPUI_FLOAT_LESS
            | OpCode::CPUI_FLOAT_LESSEQUAL
            | OpCode::CPUI_FLOAT_NAN
            | OpCode::CPUI_BOOL_NEGATE
            | OpCode::CPUI_BOOL_AND
            | OpCode::CPUI_BOOL_OR
            | OpCode::CPUI_BOOL_XOR => return true,
            _ => return false,
        }
    }
    false
}

/// A leaf of `t` returning a constant, the `return` the folded `if` keeps.
fn const_leaf(data: &Funcdata, t: &Tree) -> Option<BlockId> {
    let mut all = Vec::new();
    consts(t, &mut all);
    // Prefer a return `tailform` prints in full.
    let skipped = |b: &&BlockId| data.sblocks_ref().block(**b).get_flags() & tf::F_RET_SKIP != 0;
    all.iter().find(|b| !skipped(b)).or(all.first()).copied()
}

fn consts(t: &Tree, out: &mut Vec<BlockId>) {
    match t {
        Tree::K(_, b) => out.push(*b),
        Tree::Val(_) => {}
        Tree::Test { then, other, .. } => {
            consts(then, out);
            consts(other, out);
        }
    }
}

fn fold(data: &Funcdata, t: &Tree) -> Option<Folded> {
    Some(match t {
        Tree::K(k, _) => Folded::K(*k),
        Tree::Val(b) => Folded::E(Ex::Val(*b)),
        Tree::Test { cond, then, other } => {
            let c = *cond;
            let neg = |data: &Funcdata| tf::negatable(data, c).then_some(Ex::Leaf(c, true));
            let pos = Ex::Leaf(c, false);
            match (fold(data, then)?, fold(data, other)?) {
                (Folded::K(true), Folded::K(false)) => Folded::E(pos),
                (Folded::K(false), Folded::K(true)) => Folded::E(neg(data)?),
                (Folded::E(x), Folded::K(false)) => Folded::E(Ex::And(Box::new(pos), Box::new(x))),
                (Folded::E(x), Folded::K(true)) => Folded::E(Ex::Or(Box::new(neg(data)?), Box::new(x))),
                (Folded::K(true), Folded::E(x)) => Folded::E(Ex::Or(Box::new(pos), Box::new(x))),
                (Folded::K(false), Folded::E(x)) => Folded::E(Ex::And(Box::new(neg(data)?), Box::new(x))),
                // Equal constants would drop the test; two values need `?:`.
                (Folded::K(_), Folded::K(_)) | (Folded::E(_), Folded::E(_)) => return None,
            }
        }
    })
}

/// Operands of the folded expression: the leaves of every test chain and the
/// returned values.
fn operands(data: &Funcdata, e: &Ex) -> usize {
    fn leaves(data: &Funcdata, c: BlockId) -> usize {
        let g = data.sblocks_ref();
        if g.block(c).get_type() == BlockType::Condition {
            g.block(c).get_list().iter().map(|&x| leaves(data, x)).sum()
        } else {
            1
        }
    }
    match e {
        Ex::Leaf(c, _) => leaves(data, *c),
        Ex::Val(_) => 1,
        Ex::And(a, b) | Ex::Or(a, b) => operands(data, a) + operands(data, b),
    }
}

/// Build the condition of `e`: negate tests in place, flag value leaves, join
/// with new conditions.
fn build(data: &mut Funcdata, e: Ex, keep: &mut Vec<BlockId>) -> BlockId {
    match e {
        Ex::Leaf(c, neg) => {
            if neg {
                tf::negate(data, c, true);
            }
            keep.push(c);
            c
        }
        Ex::Val(b) => {
            data.sblocks_mut().block_mut(b).set_flag(F_BOOL_VALUE);
            keep.push(b);
            b
        }
        Ex::And(a, b) => join(data, OpCode::CPUI_BOOL_AND, *a, *b, keep),
        Ex::Or(a, b) => join(data, OpCode::CPUI_BOOL_OR, *a, *b, keep),
    }
}

fn join(data: &mut Funcdata, opc: OpCode, a: Ex, b: Ex, keep: &mut Vec<BlockId>) -> BlockId {
    let x = build(data, a, keep);
    let y = build(data, b, keep);
    glue(data, opc, x, y, keep)
}

/// `x opc y` as a condition, left-associated (`x && (y0 && y1)` is
/// `(x && y0) && y1`, the shape the structurer gives a chain and the chain
/// printer reads).
fn glue(data: &mut Funcdata, opc: OpCode, x: BlockId, y: BlockId, keep: &mut Vec<BlockId>) -> BlockId {
    let yb = data.sblocks_ref().block(y);
    if yb.get_condition_opcode() == Some(opc) && yb.get_size() == 2 {
        let (y0, y1) = (yb.get_block(0), yb.get_block(1));
        let inner = glue(data, opc, x, y0, keep);
        data.sblocks_mut().kuna_set_components(y, vec![inner, y1]);
        return y;
    }
    let g = data.sblocks_mut();
    let c = g.arena.insert(FlowBlock::new_kind(BlockKind::Condition { opc }));
    g.kuna_set_components(c, vec![x, y]);
    keep.push(c);
    c
}

/// Fold the tail found in `list` of `parent` (a list, or `list` is
/// `[parent]`): `list[site.top..]` becomes the hoisted statements and the
/// folded `if`.
fn apply(data: &mut Funcdata, parent: BlockId, list: &[BlockId], site: Site) {
    let k = site.top;
    let head = site.head;
    let mut keep = vec![head, site.ret];
    keep.extend(site.hoist.iter().map(|x| x.b));
    keep.extend(site.tests.iter().copied());
    let cond = build(data, site.ex, &mut keep);
    // A hoisted `if` keeps only the test its condition list ends in.
    for x in &site.hoist {
        if let Some(c) = x.cond {
            let mut l = data.sblocks_ref().block(x.b).get_list().to_vec();
            if l[0] != c {
                l[0] = c;
                data.sblocks_mut().kuna_set_components(x.b, l);
            }
        }
    }
    for c in data.sblocks_ref().block(head).get_list().to_vec() {
        free_except(data, c, &keep);
    }
    finish(data, head, cond, site.ret);
    if parent != head {
        for &b in &list[k..] {
            free_except(data, b, &keep);
        }
        let mut l = list[..k].to_vec();
        l.extend(site.hoist.iter().map(|x| x.b));
        l.push(head);
        data.sblocks_mut().kuna_set_components(parent, l);
    }
    for s in site.shells {
        if !keep.contains(&s) && data.sblocks_ref().arena.contains_key(s) {
            data.sblocks_mut().arena.remove(s);
        }
    }
}

fn finish(data: &mut Funcdata, ifb: BlockId, cond: BlockId, ret: BlockId) {
    let g = data.sblocks_mut();
    g.kuna_set_components(ifb, vec![cond, ret]);
    let blk = g.block_mut(ifb);
    blk.clear_flag(F_BOOL_RET_NOT);
    blk.set_flag(F_BOOL_RET);
}

/// Free `b` and its subtree, except the blocks in `keep` and theirs.
fn free_except(data: &mut Funcdata, b: BlockId, keep: &[BlockId]) {
    if keep.contains(&b) || !data.sblocks_ref().arena.contains_key(b) {
        return;
    }
    for c in data.sblocks_ref().block(b).get_list().to_vec() {
        free_except(data, c, keep);
    }
    data.sblocks_mut().arena.remove(b);
}
