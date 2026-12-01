//! (kuna `loweredswitch auto`) Re-roll a switch the compiler lowered to a
//! range check and a test of one bit of a constant mask.
//!
//! gcc lowers a switch whose cases share a few bodies to a test of the bit
//! `x - min` of a mask that lists the cases of one body, behind one unsigned
//! range check, and does so at `-O0` as well:
//!
//! ```text
//! switch (t) { case 2: case 6: case 10: case 11: return 1; } return 0;
//! if (t <= 11 && (0xc44 >> t & 1)) return 1; return 0;
//! ```
//!
//! An unoptimizing gcc tests one value against several constants only when it
//! lowers a switch, so in a function [`crate::p3_dataflow::kuna_unoptimized`]
//! calls unoptimized a bit test is the source's switch. [`recover`] finds the
//! compare tree around such a test: every conditional branch whose condition
//! is computed from one value `x` and constants alone, from a head through
//! blocks that compute nothing else. It evaluates the tree for every value of
//! `x` that can change an outcome, and the mask lists the case values exactly,
//! so the case labels are read off the tree instead of guessed: a value is a
//! case of the body the tree sends it to, and the default is where the tree
//! sends the values no test singles out. The record goes to the lowered-switch
//! install like any other cascade.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::{calc_int_min, calc_mask, sign_extend_sized, Address};
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::block::{block_get_start, BlockType};
use crate::context::{BlockId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p2_lift::kuna_loweredswitch::KunaLoweredSwitchRecord;
use crate::p2_lift::kuna_loweredswitchexact::install_keeps_statements;
use crate::p2_lift::kuna_loweredswitchpath::returned_storage;
use crate::p2_lift::kuna_loweredswitchvalue::ValueCheck;

/// The most case labels a re-rolled bit test may print.
const MAX_LABELS: usize = 64;
/// Deepest expression followed from a branch condition.
const DEPTH: u32 = 24;
/// The most heads tried per selector.
const MAX_HEADS: usize = 16;

/// A conditional branch whose condition is a function of one value.
#[derive(Clone, Copy, Debug)]
struct Node {
    x: VarnodeId,
    cond: VarnodeId,
    flip: bool,
    on_true: BlockId,
    on_false: BlockId,
    bit: bool,
    pure: bool,
}

/// A bit-test switch of `data`, with the block whose branch it replaces.
pub(crate) fn recover(data: &Funcdata) -> Option<(BlockId, KunaLoweredSwitchRecord)> {
    let mut nodes: BTreeMap<BlockId, Node> = BTreeMap::new();
    let mut order: Vec<BlockId> = Vec::new();
    for i in 0..data.bblocks_get_size() {
        let b = data.bblocks_get_block(i);
        if let Some(n) = node(data, b) {
            nodes.insert(b, n);
            order.push(b);
        }
    }
    let mut selectors: Vec<VarnodeId> = Vec::new();
    for b in &order {
        let n = nodes[b];
        if n.bit && !selectors.contains(&n.x) {
            selectors.push(n.x);
        }
    }
    if std::env::var_os("KUNA_BSW_DBG").is_some() { eprintln!("BSWDBG nodes {:?} selectors {:?}", nodes.iter().map(|(b, n)| (b, n.bit, n.pure, n.x)).collect::<Vec<_>>(), selectors); }
    for x in selectors {
        let over: Vec<BlockId> = order.iter().copied().filter(|b| nodes[b].x == x).collect();
        let children: BTreeSet<BlockId> =
            over.iter().flat_map(|b| [nodes[b].on_true, nodes[b].on_false]).filter(|c| is_child(&nodes, *c, x)).collect();
        let mut heads: Vec<BlockId> = over.iter().copied().filter(|b| !children.contains(b)).collect();
        heads.extend(over.iter().copied().filter(|b| children.contains(b)));
        let mut tried = 0;
        for head in heads.into_iter().take(MAX_HEADS) {
            let tree = tree(head, &nodes, x);
            if !tree.iter().any(|b| nodes[b].bit) {
                continue;
            }
            let i = tried;
            tried += 1;
            let r = record(data, head, &tree, &nodes, x);
            if std::env::var_os("KUNA_BSW_DBG").is_some() { eprintln!("BSWDBG head {:?} tree {:?} rec {:?}", head, tree, r.as_ref().map(|r| (&r.case_vals, &r.case_targets, &r.default_target))); }
            let Some(rec) = r else { continue };
            if i > 0
                && (data.bblocks_ref().block(head).size_in() > 1
                    || crate::p2_lift::kuna_loweredswitchheads::case_body_entered_elsewhere(data, head, &rec))
            {
                continue;
            }
            return Some((head, rec));
        }
    }
    None
}

/// True when `b` can continue a tree over `x`: a node over `x` that computes
/// nothing else.
fn is_child(nodes: &BTreeMap<BlockId, Node>, b: BlockId, x: VarnodeId) -> bool {
    nodes.get(&b).is_some_and(|n| n.x == x && n.pure)
}

/// The blocks of the compare tree at `head`: the head, and every node that a
/// node of the tree branches to and that [`is_child`].
fn tree(head: BlockId, nodes: &BTreeMap<BlockId, Node>, x: VarnodeId) -> BTreeSet<BlockId> {
    let mut tree: BTreeSet<BlockId> = BTreeSet::new();
    let mut stack = vec![head];
    while let Some(b) = stack.pop() {
        if !tree.insert(b) {
            continue;
        }
        let n = nodes[&b];
        stack.extend([n.on_true, n.on_false].into_iter().filter(|&c| is_child(nodes, c, x)));
    }
    tree
}

/// The branch at the end of `b`, when its condition is a function of one
/// value and constants.
fn node(data: &Funcdata, b: BlockId) -> Option<Node> {
    let blk = data.bblocks_ref().block(b);
    if blk.get_type() != BlockType::Basic || blk.size_out() != 2 || blk.is_switch_out() {
        return None;
    }
    let tail = data.obank().get(data.bb_op_tail(b)?)?;
    if tail.code() != OpCode::CPUI_CBRANCH {
        return None;
    }
    let cond = tail.get_in(1)?;
    let mut leaves: BTreeSet<VarnodeId> = BTreeSet::new();
    let mut bit = false;
    if !leaves_of(data, cond, &mut leaves, &mut bit, 0) || leaves.len() != 1 {
        return None;
    }
    let x = *leaves.iter().next()?;
    if cond == x {
        return None;
    }
    let pure = data.bb_ops(b).iter().all(|&o| data.obank().get(o).is_some_and(|o| o.code() == OpCode::CPUI_CBRANCH || evaluable(o.code())));
    Some(Node { x, cond, flip: tail.is_boolean_flip(), on_true: blk.get_true_out(), on_false: blk.get_false_out(), bit, pure })
}

/// Collect the non-constant leaves `vn` is computed from through evaluable
/// ops; `bit` is set when a constant is shifted by a computed amount.
fn leaves_of(data: &Funcdata, vn: VarnodeId, leaves: &mut BTreeSet<VarnodeId>, bit: &mut bool, depth: u32) -> bool {
    if depth > DEPTH || leaves.len() > 1 {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() {
        return true;
    }
    let def = v.get_def().and_then(|d| data.obank().get(d));
    let Some(op) = def.filter(|op| evaluable(op.code())) else {
        leaves.insert(vn);
        return true;
    };
    if matches!(op.code(), OpCode::CPUI_INT_LEFT | OpCode::CPUI_INT_RIGHT)
        && op.get_in(0).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant())
    {
        *bit = true;
    }
    (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|x| leaves_of(data, x, leaves, bit, depth + 1)))
}

/// Ops [`eval`] computes; a block holding nothing else computes no statement.
fn evaluable(code: OpCode) -> bool {
    use OpCode::*;
    matches!(
        code,
        CPUI_COPY
            | CPUI_CAST
            | CPUI_INT_ZEXT
            | CPUI_INT_SEXT
            | CPUI_SUBPIECE
            | CPUI_INT_ADD
            | CPUI_INT_SUB
            | CPUI_INT_AND
            | CPUI_INT_OR
            | CPUI_INT_XOR
            | CPUI_INT_LEFT
            | CPUI_INT_RIGHT
            | CPUI_INT_SRIGHT
            | CPUI_INT_NEGATE
            | CPUI_INT_2COMP
            | CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_INT_LESS
            | CPUI_INT_LESSEQUAL
            | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL
            | CPUI_BOOL_NEGATE
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
            | CPUI_BOOL_XOR
    )
}

/// The value of `vn` when `x` holds `v`.
pub(crate) fn eval(data: &Funcdata, vn: VarnodeId, x: VarnodeId, v: uintb) -> Option<uintb> {
    eval_at(data, vn, x, v, 0)
}

fn eval_at(data: &Funcdata, vn: VarnodeId, x: VarnodeId, v: uintb, depth: u32) -> Option<uintb> {
    use OpCode::*;
    let node = data.vbank().get(vn)?;
    let size = node.get_size();
    let mask = calc_mask(size);
    if vn == x {
        return Some(v & mask);
    }
    if node.is_constant() {
        return Some(node.get_offset() & mask);
    }
    if depth > DEPTH {
        return None;
    }
    let op = data.obank().get(node.get_def()?)?;
    let input = |i: int4| -> Option<(uintb, int4)> {
        let a = op.get_in(i)?;
        Some((eval_at(data, a, x, v, depth + 1)?, data.vbank().get(a)?.get_size()))
    };
    let (a, asize) = input(0)?;
    let bits = |s: int4| (s * 8) as u64;
    let r = match op.code() {
        CPUI_COPY | CPUI_CAST | CPUI_INT_ZEXT => a,
        CPUI_INT_SEXT => sign_extend_sized(a, asize, size),
        CPUI_SUBPIECE => {
            let (k, _) = input(1)?;
            if k >= 8 {
                0
            } else {
                a >> (k * 8)
            }
        }
        CPUI_INT_NEGATE => !a,
        CPUI_INT_2COMP => a.wrapping_neg(),
        CPUI_BOOL_NEGATE => (a == 0) as uintb,
        _ => {
            let (b, _) = input(1)?;
            let sa = sign_extend_sized(a, asize, 8) as i64;
            let sb = sign_extend_sized(b, asize, 8) as i64;
            match op.code() {
                CPUI_INT_ADD => a.wrapping_add(b),
                CPUI_INT_SUB => a.wrapping_sub(b),
                CPUI_INT_AND => a & b,
                CPUI_INT_OR => a | b,
                CPUI_INT_XOR => a ^ b,
                CPUI_INT_LEFT => {
                    if b >= bits(size) {
                        0
                    } else {
                        a << b
                    }
                }
                CPUI_INT_RIGHT => {
                    if b >= bits(asize) {
                        0
                    } else {
                        a >> b
                    }
                }
                CPUI_INT_SRIGHT => {
                    let sh = b.min(bits(asize) - 1);
                    (sa >> sh) as uintb
                }
                CPUI_INT_EQUAL => (a == b) as uintb,
                CPUI_INT_NOTEQUAL => (a != b) as uintb,
                CPUI_INT_LESS => (a < b) as uintb,
                CPUI_INT_LESSEQUAL => (a <= b) as uintb,
                CPUI_INT_SLESS => (sa < sb) as uintb,
                CPUI_INT_SLESSEQUAL => (sa <= sb) as uintb,
                CPUI_BOOL_AND => (a != 0 && b != 0) as uintb,
                CPUI_BOOL_OR => (a != 0 || b != 0) as uintb,
                CPUI_BOOL_XOR => ((a != 0) != (b != 0)) as uintb,
                _ => return None,
            }
        }
    };
    Some(r & mask)
}

/// `x` widened by an extension, then offset by a constant, at `width` bytes:
/// `(ext(x) + add) mod 2^width`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Affine {
    ext: Option<OpCode>,
    width: int4,
    add: uintb,
}

impl Affine {
    /// The value of `x` the affine map sends to `t`, if any.
    fn preimage(self, t: uintb, xsize: int4) -> Option<uintb> {
        let u = t.wrapping_sub(self.add) & calc_mask(self.width);
        match self.ext {
            None => Some(u),
            Some(OpCode::CPUI_INT_ZEXT) => (u <= calc_mask(xsize)).then_some(u),
            _ => {
                let lo = u & calc_mask(xsize);
                (sign_extend_sized(lo, xsize, self.width) & calc_mask(self.width) == u).then_some(lo)
            }
        }
    }

    /// The values where the map wraps, unsigned or signed.
    fn wraps(self) -> [uintb; 4] {
        let m = calc_mask(self.width);
        let min = calc_int_min(self.width);
        [0, m, min, min.wrapping_sub(1) & m]
    }
}

/// `vn` as an [`Affine`] map of `x`.
fn affine(data: &Funcdata, vn: VarnodeId, x: VarnodeId, xsize: int4, depth: u32) -> Option<Affine> {
    use OpCode::*;
    if vn == x {
        return Some(Affine { ext: None, width: xsize, add: 0 });
    }
    if depth > DEPTH {
        return None;
    }
    let node = data.vbank().get(vn)?;
    let size = node.get_size();
    let op = data.obank().get(node.get_def()?)?;
    let konst = |i: int4| op.get_in(i).and_then(|c| data.vbank().get(c)).filter(|c| c.is_constant()).map(|c| c.get_offset());
    let inner = |i: int4| affine(data, op.get_in(i)?, x, xsize, depth + 1);
    match op.code() {
        CPUI_COPY | CPUI_CAST => inner(0).filter(|a| a.width == size),
        CPUI_INT_ZEXT | CPUI_INT_SEXT => {
            let a = inner(0)?;
            (a.ext.is_none() && a.add == 0 && a.width == xsize && size > xsize).then_some(Affine { ext: Some(op.code()), width: size, add: 0 })
        }
        CPUI_INT_ADD | CPUI_INT_SUB => {
            let (a, c) = match (konst(0), konst(1)) {
                (None, Some(c)) => (inner(0)?, c),
                (Some(c), None) if op.code() == CPUI_INT_ADD => (inner(1)?, c),
                _ => return None,
            };
            if a.width != size {
                return None;
            }
            let add = if op.code() == CPUI_INT_ADD { a.add.wrapping_add(c) } else { a.add.wrapping_sub(c) };
            Some(Affine { add: add & calc_mask(size), ..a })
        }
        CPUI_SUBPIECE => {
            let a = inner(0)?;
            if konst(1) != Some(0) || size < xsize || size > a.width {
                return None;
            }
            Some(Affine { ext: if size == xsize { None } else { a.ext }, width: size, add: a.add & calc_mask(size) })
        }
        _ => None,
    }
}

/// The values of `x` where an outcome of the condition `vn` can change, and
/// for each shift of a constant the values of `x` whose amount is in range.
/// False when the condition is not built from compares of affine maps of `x`
/// with constants and bit tests of constants by such maps.
fn breakpoints(data: &Funcdata, vn: VarnodeId, x: VarnodeId, xsize: int4, points: &mut BTreeSet<uintb>, windows: &mut Vec<BTreeSet<uintb>>, depth: u32) -> bool {
    use OpCode::*;
    if depth > DEPTH {
        return false;
    }
    let Some(node) = data.vbank().get(vn) else { return false };
    if node.is_constant() {
        return true;
    }
    let Some(op) = node.get_def().and_then(|d| data.obank().get(d)) else { return false };
    let konst = |i: int4| op.get_in(i).and_then(|c| data.vbank().get(c)).filter(|c| c.is_constant()).map(|c| c.get_offset());
    let add = |a: Affine, targets: &[uintb], points: &mut BTreeSet<uintb>| {
        points.extend(targets.iter().chain(a.wraps().iter()).filter_map(|&t| a.preimage(t, xsize)));
    };
    match op.code() {
        CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL => {
            let (other, k) = match (konst(0), konst(1)) {
                (None, Some(k)) => (op.get_in(0), k),
                (Some(k), None) => (op.get_in(1), k),
                _ => return false,
            };
            let Some(other) = other else { return false };
            if let Some(a) = affine(data, other, x, xsize, 0) {
                let m = calc_mask(a.width);
                add(a, &[k.wrapping_sub(1) & m, k & m, k.wrapping_add(1) & m], points);
                return true;
            }
            breakpoints(data, other, x, xsize, points, windows, depth + 1)
        }
        CPUI_BOOL_NEGATE | CPUI_BOOL_AND | CPUI_BOOL_OR | CPUI_BOOL_XOR | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR
        | CPUI_INT_ZEXT | CPUI_COPY | CPUI_CAST | CPUI_SUBPIECE => (0..op.num_input()).all(|i| {
            if op.code() == CPUI_SUBPIECE && i == 1 {
                return true;
            }
            op.get_in(i).is_some_and(|a| breakpoints(data, a, x, xsize, points, windows, depth + 1))
        }),
        CPUI_INT_LEFT | CPUI_INT_RIGHT if konst(0).is_some() => {
            let Some((a, limit)) = op.get_in(1).and_then(|s| shift_amount(data, s, x, xsize)) else { return false };
            let range = limit.min(node.get_size() as uintb * 8).min(64);
            let window: BTreeSet<uintb> = (0..range).filter_map(|t| a.preimage(t, xsize)).collect();
            add(a, &[range, calc_mask(a.width)], points);
            points.extend(window.iter().copied());
            windows.push(window);
            true
        }
        _ => false,
    }
}

/// A shift amount as an [`Affine`] map of `x`, below the masks and
/// truncations that keep it in range, with the number of amounts those let
/// through unchanged.
fn shift_amount(data: &Funcdata, mut vn: VarnodeId, x: VarnodeId, xsize: int4) -> Option<(Affine, uintb)> {
    use OpCode::*;
    let mut limit: uintb = 1 << 16;
    for _ in 0..8 {
        if let Some(a) = affine(data, vn, x, xsize, 0) {
            return Some((a, limit));
        }
        let node = data.vbank().get(vn)?;
        let op = data.obank().get(node.get_def()?)?;
        let konst = |i: int4| op.get_in(i).and_then(|c| data.vbank().get(c)).filter(|c| c.is_constant()).map(|c| c.get_offset());
        match op.code() {
            CPUI_INT_AND => {
                let (other, m) = match (konst(0), konst(1)) {
                    (None, Some(m)) => (op.get_in(0)?, m),
                    (Some(m), None) => (op.get_in(1)?, m),
                    _ => return None,
                };
                if m == 0 || m & m.wrapping_add(1) != 0 {
                    return None;
                }
                limit = limit.min(m.wrapping_add(1));
                vn = other;
            }
            CPUI_SUBPIECE => {
                if konst(1) != Some(0) {
                    return None;
                }
                if node.get_size() < 8 {
                    limit = limit.min(1 << (node.get_size() * 8));
                }
                vn = op.get_in(0)?;
            }
            CPUI_INT_ZEXT | CPUI_COPY | CPUI_CAST => vn = op.get_in(0)?,
            _ => return None,
        }
    }
    None
}

/// The record of the switch the tree at `head` routes `x` by, when every value
/// can be routed and few enough are singled out.
fn record(data: &Funcdata, head: BlockId, tree: &BTreeSet<BlockId>, nodes: &BTreeMap<BlockId, Node>, x: VarnodeId) -> Option<KunaLoweredSwitchRecord> {
    let xv = data.vbank().get(x)?;
    let xsize = xv.get_size();
    if !(1..=8).contains(&xsize) {
        return None;
    }
    let xmask = calc_mask(xsize);
    let mut windows: BTreeMap<BlockId, Vec<BTreeSet<uintb>>> = BTreeMap::new();
    let points: Vec<uintb> = if xsize == 1 {
        (0..=xmask).collect()
    } else {
        let min = calc_int_min(xsize);
        let mut points: BTreeSet<uintb> = [0, xmask, min, min - 1].into_iter().collect();
        for &b in tree {
            let mut w = Vec::new();
            if !breakpoints(data, nodes[&b].cond, x, xsize, &mut points, &mut w, 0) {
                return None;
            }
            windows.insert(b, w);
        }
        points.into_iter().collect()
    };

    let mut routed: Vec<(uintb, BlockId)> = Vec::with_capacity(points.len());
    for &v in &points {
        let mut b = head;
        let mut steps = 0;
        while tree.contains(&b) {
            steps += 1;
            if steps > tree.len() + 1 {
                return None;
            }
            let n = nodes.get(&b)?;
            if windows.get(&b).is_some_and(|ws| ws.iter().any(|w| !w.contains(&v))) {
                return None;
            }
            let holds = eval(data, n.cond, x, v)? != 0;
            b = if holds != n.flip { n.on_true } else { n.on_false };
        }
        routed.push((v, b));
    }

    let default = if xsize == 1 {
        let mut count: BTreeMap<BlockId, usize> = BTreeMap::new();
        for &(_, b) in &routed {
            *count.entry(b).or_insert(0) += 1;
        }
        count.into_iter().max_by_key(|&(b, c)| (c, std::cmp::Reverse(b)))?.0
    } else {
        let mut gap: Option<BlockId> = None;
        for w in routed.windows(2) {
            if w[1].0 > w[0].0 + 1 {
                match gap {
                    Some(g) if g != w[0].1 => return None,
                    _ => gap = Some(w[0].1),
                }
            }
        }
        gap?
    };

    let start = |b: BlockId| block_get_start(&data.bblocks_ref().arena, b);
    let mut by_start: BTreeMap<Address, BlockId> = BTreeMap::new();
    let mut case_vals: Vec<uintb> = Vec::new();
    let mut case_targets: Vec<Address> = Vec::new();
    for &(v, b) in routed.iter().chain(std::iter::once(&(0, default))) {
        if data.bblocks_ref().block(b).get_type() != BlockType::Basic {
            return None;
        }
        match by_start.get(&start(b)) {
            Some(&o) if o != b => return None,
            _ => {
                by_start.insert(start(b), b);
            }
        }
        if b != default {
            case_vals.push(v);
            case_targets.push(start(b));
        }
    }
    if case_vals.is_empty() || case_vals.len() > MAX_LABELS {
        return None;
    }
    let sign_bit = calc_int_min(xsize);
    if case_vals.iter().any(|&v| v & sign_bit != 0) {
        return None;
    }

    let space = xv.get_addr().get_space()?.clone();
    let load_at = match space.get_type() {
        spacetype::IPTR_INTERNAL => {
            let def = data.obank().get(xv.get_def()?)?;
            (def.code() == OpCode::CPUI_LOAD).then(|| def.get_addr().clone())
        }
        _ => None,
    };
    if space.get_type() != spacetype::IPTR_PROCESSOR && space.get_type() != spacetype::IPTR_SPACEBASE && load_at.is_none() {
        return None;
    }
    if data.get_arch().switch_selector_guard && !xv.is_written() {
        return None;
    }
    let targets: Vec<BlockId> = by_start.values().copied().collect();
    if !install_keeps_statements(data, head, &targets) || entered_from_before(data, head, tree, &targets) {
        return None;
    }
    let branch_addr = data.obank().get(data.bb_op_tail(head)?)?.get_addr().clone();
    Some(KunaLoweredSwitchRecord {
        branch_addr,
        var_addr: xv.get_addr().clone(),
        var_size: xsize,
        case_vals,
        case_targets,
        default_target: start(default),
        signed_labels: true,
        value: ValueCheck::for_value(data, x),
        load_at,
        spine: Vec::new(),
        returns: returned_storage(data),
        linear: false,
        shape_without: None,
        base_shape: false,
        retry: false,
        bits: true,
        calls: call_inputs(data),
        compiled: crate::p3_dataflow::kuna_unoptimized::verdict(data),
    })
}

/// True when a block the switch at `head` dispatches to is also entered from a
/// block outside the compare tree that `head` does not dominate: a jump into
/// the switch from the code before it, which the structurer cannot print.
fn entered_from_before(data: &Funcdata, head: BlockId, tree: &BTreeSet<BlockId>, targets: &[BlockId]) -> bool {
    let blocks = data.bblocks_ref();
    targets.iter().any(|&t| {
        let blk = blocks.block(t);
        (0..blk.size_in()).map(|i| blk.get_in(i)).any(|p| !tree.contains(&p) && !blocks.dominates(head, Some(p)))
    })
}

/// The number of arguments each call of `data` passes, by call address.
fn call_inputs(data: &Funcdata) -> Vec<(Address, int4)> {
    let mut out: Vec<(Address, int4)> = Vec::new();
    for fc in data.call_specs() {
        let Some(op) = data.obank().get(fc.get_op()) else { continue };
        if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) && !out.iter().any(|(a, _)| a == op.get_addr()) {
            out.push((op.get_addr().clone(), op.num_input() - 1));
        }
    }
    out
}

/// The raw ops of `head` that the condition of its branch `cbranch` reads,
/// directly or through other ops of the block, in block order.
pub(crate) fn condition_slice(data: &Funcdata, head: BlockId, cbranch: crate::context::OpId) -> Vec<crate::context::OpId> {
    let ops = data.bb_ops(head);
    let Some(end) = ops.iter().position(|&o| o == cbranch) else { return Vec::new() };
    let mut slice: BTreeSet<usize> = BTreeSet::new();
    let mut work: Vec<(VarnodeId, usize)> = data.obank().get(cbranch).and_then(|o| o.get_in(1)).map(|c| (c, end)).into_iter().collect();
    while let Some((vn, pos)) = work.pop() {
        let Some(at) = location(data, vn) else { continue };
        let Some(w) = (0..pos).rev().find(|&i| data.obank().get(ops[i]).and_then(|o| o.get_out()).and_then(|v| location(data, v)).is_some_and(|l| l.overlaps(&at))) else {
            continue;
        };
        if slice.len() > 64 || !slice.insert(w) {
            continue;
        }
        let Some(op) = data.obank().get(ops[w]) else { continue };
        work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|v| (v, w)));
    }
    if std::env::var_os("KUNA_BSW_DBG").is_some() { eprintln!("BSWDBG slice {:?}", slice.iter().map(|&i| (data.obank().get(ops[i]).map(|o| (o.get_addr().get_offset(), o.code())))).collect::<Vec<_>>()); }
    slice.into_iter().map(|i| ops[i]).collect()
}

/// Destroy the ops of `head` that computed only the branch the switch
/// replaced: the ops of `slice` and those reading what they write, when they
/// write a register or temporary nothing reads any more, neither a later op of
/// `head` before it is overwritten nor a path from `targets` (with returns and
/// calls as `seen` shows them). Last first, until none is left.
pub(crate) fn prune_condition(data: &mut Funcdata, head: BlockId, slice: &[crate::context::OpId], targets: &[BlockId], seen: crate::p2_lift::kuna_loweredswitchexact::Seen) {
    let ops = data.bb_ops(head);
    let mut candidates: BTreeSet<crate::context::OpId> = slice.iter().copied().collect();
    for (i, &op) in ops.iter().enumerate() {
        if candidates.contains(&op) {
            continue;
        }
        let Some(o) = data.obank().get(op) else { continue };
        let reads: Vec<Loc> = (0..o.num_input()).filter_map(|k| o.get_in(k)).filter_map(|v| location(data, v)).collect();
        let feeds = ops[..i].iter().filter(|p| candidates.contains(p)).any(|&p| {
            data.obank().get(p).and_then(|p| p.get_out()).and_then(|v| location(data, v)).is_some_and(|w| reads.iter().any(|r| r.overlaps(&w)))
        });
        if feeds {
            candidates.insert(op);
        }
    }
    loop {
        let mut changed = false;
        let ops = data.bb_ops(head);
        for (i, &op) in ops.iter().enumerate().rev() {
            if !candidates.contains(&op) || !prunable(data, op) {
                continue;
            }
            let Some(o) = data.obank().get(op) else { continue };
            let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)) else { continue };
            let (addr, size) = (out.get_addr().clone(), out.get_size());
            let Some(at) = o.get_out().and_then(|v| location(data, v)) else { continue };
            let mut overwritten = false;
            let mut read = false;
            for &later in &ops[i + 1..] {
                let Some(l) = data.obank().get(later) else { continue };
                if (0..l.num_input()).filter_map(|k| l.get_in(k)).filter_map(|v| location(data, v)).any(|r| r.overlaps(&at)) {
                    read = true;
                    break;
                }
                if l.get_out().and_then(|v| location(data, v)).is_some_and(|w| w.covers(&at)) {
                    overwritten = true;
                    break;
                }
            }
            if read || (!overwritten && crate::p2_lift::kuna_loweredswitchexact::used_from(data, targets, &addr, size, seen)) {
                continue;
            }
            data.op_destroy(op);
            changed = true;
        }
        if !changed {
            break;
        }
    }
}

/// An op without an effect besides its output, writing a register or temporary.
fn prunable(data: &Funcdata, op: crate::context::OpId) -> bool {
    use OpCode::*;
    let Some(o) = data.obank().get(op) else { return false };
    let effect = matches!(
        o.code(),
        CPUI_STORE | CPUI_LOAD | CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER | CPUI_RETURN
            | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_NEW | CPUI_CPOOLREF
    );
    let space = o.get_out().and_then(|v| data.vbank().get(v)).and_then(|v| v.get_addr().get_space().map(|s| s.get_type()));
    !effect && matches!(space, Some(spacetype::IPTR_PROCESSOR) | Some(spacetype::IPTR_INTERNAL))
}

/// A storage range: space index, first offset, end offset.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Loc(int4, uintb, uintb);

impl Loc {
    fn overlaps(&self, o: &Loc) -> bool {
        self.0 == o.0 && self.1 < o.2 && o.1 < self.2
    }
    fn covers(&self, o: &Loc) -> bool {
        self.0 == o.0 && self.1 <= o.1 && o.2 <= self.2
    }
}

fn location(data: &Funcdata, vn: VarnodeId) -> Option<Loc> {
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        return None;
    }
    let s = v.get_addr().get_space()?;
    Some(Loc(s.get_index(), v.get_offset(), v.get_offset().wrapping_add(v.get_size() as uintb)))
}

/// TEMP debug: a compact dump of the basic blocks and their ops.
pub(crate) fn debug_dump(data: &Funcdata) -> String {
    let mut out = String::new();
    let vn = |v: Option<VarnodeId>| -> String {
        match v.and_then(|v| data.vbank().get(v)) {
            Some(x) if x.is_constant() => format!("#{:#x}", x.get_offset()),
            Some(x) => format!("{}{:#x}:{}", x.get_addr().get_space().map(|s| s.get_name().chars().next().unwrap_or('?')).unwrap_or('?'), x.get_offset(), x.get_size()),
            None => "-".into(),
        }
    };
    for i in 0..data.bblocks_get_size() {
        let b = data.bblocks_get_block(i);
        let blk = data.bblocks_ref().block(b);
        let outs: Vec<String> = (0..blk.size_out()).map(|k| format!("{:#x}", block_get_start(&data.bblocks_ref().arena, blk.get_out(k)).get_offset())).collect();
        out.push_str(&format!("B{} {:#x} -> {:?}\n", i, block_get_start(&data.bblocks_ref().arena, b).get_offset(), outs));
        for op in data.bb_ops(b) {
            let Some(o) = data.obank().get(op) else { continue };
            let ins: Vec<String> = (0..o.num_input()).map(|k| vn(o.get_in(k))).collect();
            out.push_str(&format!("   {:#x} {} = {:?} {}\n", o.get_addr().get_offset(), vn(o.get_out()), o.code(), ins.join(" ")));
        }
    }
    out
}

/// TEMP debug: the structured block tree.
pub(crate) fn debug_tree(data: &Funcdata) -> String {
    let graph = data.sblocks_ref();
    let mut out = String::new();
    let Some(root) = graph.root else { return out };
    let mut stack = vec![(root, 0usize)];
    while let Some((b, d)) = stack.pop() {
        let blk = graph.block(b);
        let leaf = graph.get_front_leaf(b).map(|l| block_get_start(&data.bblocks_ref().arena, data.bblocks_get_block(0)).get_offset() * 0 + block_get_start(&graph.arena, l).get_offset());
        out.push_str(&format!("{}{:?} {:?} leaf={:x?} goto={:?}/{:?}\n", "  ".repeat(d), blk.get_type(), b, leaf, blk.get_goto_target(), blk.get_if_goto_target()));
        for i in (0..blk.get_size()).rev() {
            stack.push((blk.get_block(i), d + 1));
        }
    }
    out
}
