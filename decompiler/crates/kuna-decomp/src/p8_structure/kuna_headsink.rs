//! Run the statement a loop's latch and the code in front of the loop both end
//! with once, at the top of the loop (`option headsink`).
//!
//! An optimizing compiler software-pipelines a loop's first statement: it
//! computes the value (often a load of the next element) once in front of the
//! loop and again at the end of every iteration, after the exit test.  The
//! structurer then prints `S; while( true ) { B; if (C) break; S; }` for a loop
//! the source wrote as `while (true) { S; B; if (C) break; }`.
//!
//! [`ActionHeadSink`] runs after variable merging.  For a loop header `H`
//! entered from one block `P` and closed by one latch `L`, it takes the last
//! statement `V = E` of `L` and the definition of `V` that reaches `H` from `P`,
//! and when the two compute the same value it deletes the one in front of the
//! loop and moves `L`'s to the top of `H`.  The move is exact:
//! - `V` is a register-held variable, and `H` reads the two definitions only
//!   through its phi (nothing else reads them);
//! - on the back edge nothing runs between the end of `L` and the top of `H`;
//!   the operations `L` keeps after the expression's first operation write no
//!   memory when `E` reads memory, and none of `E`'s variables (SSA);
//! - on the entry edge `E`, with each variable replaced by the value it enters
//!   `H` with, is the definition in `P` operation by operation (through copies),
//!   so it evaluates to the same value, and when `E` reads memory nothing in `P`
//!   after the definition writes memory; or the definition is a constant and `E`
//!   on entry is a load of read-only image bytes that hold it.
//!
//! So `H` sees the same value of `V` on both edges, and every statement still
//! runs in the same order on every path.  The emptied latch block is removed
//! by the late do-nothing pass, and [`testsink`](super::kuna_testsink) may then
//! move the latch's remaining statements ahead of the exit test.  When the
//! header itself exits, the moved statement prints in the loop condition
//! (`while (v = *p, v)`).  Unoptimized functions are left alone.

use std::collections::BTreeSet;

use kuna_base::address::calc_mask;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// \brief Move the statement a loop's latch shares with the loop's entry to the loop top.
pub struct ActionHeadSink {
    base: ActionBase,
}

impl ActionHeadSink {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionHeadSink { base: ActionBase::new(0, "headsink", g) })
    }
}

impl Action for ActionHeadSink {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionHeadSink { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().head_sink || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data) {
            return 0;
        }
        let blocks: Vec<BlockId> = (0..data.bblocks_get_size()).map(|i| data.bblocks_get_block(i)).collect();
        for h in blocks {
            // Each accepted move exposes the latch's next statement.
            for _ in 0..16 {
                match plan(data, h) {
                    Ok(p) => {
                        execute(data, &p);
                        self.base.count += 1;
                    }
                    Err(_) => break,
                }
            }
        }
        0
    }
}

type Verdict<T> = Result<T, &'static str>;

/// One accepted move.
struct Plan {
    h: BlockId,
    l: BlockId,
    /// The phi of `V` in `H`.
    phi: OpId,
    /// `V`'s definition reaching `H` from `P`.
    def: OpId,
    /// The latch statement and the operations of its expression, in block order.
    moved: Vec<OpId>,
    /// `(op, slot, vn)`: a moved op reads `vn`, the value at the top of `H`.
    subst: Vec<(OpId, i32, VarnodeId)>,
}

fn code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).unwrap().code()
}

fn out(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    data.obank().get(op).unwrap().get_out()
}

fn input(data: &Funcdata, op: OpId, slot: i32) -> Option<VarnodeId> {
    data.obank().get(op).unwrap().get_in(slot)
}

fn num_input(data: &Funcdata, op: OpId) -> i32 {
    data.obank().get(op).unwrap().num_input()
}

fn parent(data: &Funcdata, op: OpId) -> BlockId {
    data.obank().get(op).unwrap().get_parent().unwrap()
}

fn implied(data: &Funcdata, vn: VarnodeId) -> bool {
    let v = data.vbank().get(vn).unwrap();
    v.is_implied() && v.get_def().is_some()
}

fn readers(data: &Funcdata, vn: VarnodeId) -> usize {
    data.vbank().get(vn).unwrap().descend_iter().count()
}

/// Ops with an effect beyond their output.
fn effectful(c: OpCode) -> bool {
    matches!(
        c,
        OpCode::CPUI_STORE
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_NEW
            | OpCode::CPUI_BRANCH
            | OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_RETURN
    )
}

/// A register or temporary that is not mapped to memory.
fn register_held(data: &Funcdata, vn: VarnodeId) -> bool {
    let v = data.vbank().get(vn).unwrap();
    let space = v.get_space();
    let reg_or_temp = space.get_type() == spacetype::IPTR_INTERNAL
        || (space.get_type() == spacetype::IPTR_PROCESSOR && space.get_name() == "register");
    reg_or_temp && !v.is_addr_tied() && !v.is_persist() && !v.is_volatile()
}

/// Whether `op` may change memory: an effect, a memory-held output, or an
/// INDIRECT standing for another op's effect.
fn writes_memory(data: &Funcdata, op: OpId) -> bool {
    let c = code(data, op);
    if matches!(c, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND) {
        return false;
    }
    if effectful(c) || c == OpCode::CPUI_INDIRECT {
        return true;
    }
    out(data, op).is_some_and(|o| !register_held(data, o))
}

/// A value through copies: a constant `(value, size)` or the varnode a copy chain starts from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Const(u64, i32),
    Vn(VarnodeId),
}

fn canon(data: &Funcdata, mut vn: VarnodeId) -> Key {
    for _ in 0..32 {
        let v = data.vbank().get(vn).unwrap();
        if v.is_constant() {
            return Key::Const(v.get_offset() & calc_mask(v.get_size()), v.get_size());
        }
        match v.get_def() {
            Some(d) if code(data, d) == OpCode::CPUI_COPY => {
                let i = input(data, d, 0).unwrap();
                if data.vbank().get(i).unwrap().is_volatile() {
                    return Key::Vn(vn);
                }
                vn = i;
            }
            _ => return Key::Vn(vn),
        }
    }
    Key::Vn(vn)
}

/// The loop context of one candidate.
struct Ctx<'a> {
    data: &'a Funcdata,
    h: BlockId,
    p: BlockId,
    /// Slots of `H`'s inputs from `P` and from `L`.
    entry_slot: i32,
    back_slot: i32,
    body: BTreeSet<BlockId>,
    /// Operations of the latch statement's expression (in `L`).
    tree: BTreeSet<OpId>,
    /// Ops on the entry side the match went through.
    entry_ops: Vec<OpId>,
    reads_memory: bool,
}

impl Ctx<'_> {
    /// `(value on entry, value at the top of H)` of the latch's read of `vn`.
    fn at_head(&self, vn: VarnodeId) -> Verdict<(VarnodeId, VarnodeId)> {
        let data = self.data;
        let v = data.vbank().get(vn).unwrap();
        if v.is_free() || v.is_volatile() {
            return Err("input storage");
        }
        match v.get_def() {
            Some(d) if self.body.contains(&parent(data, d)) => {}
            _ => return Ok((vn, vn)),
        }
        for op in data.bb_ops(self.h) {
            if code(data, op) != OpCode::CPUI_MULTIEQUAL {
                break;
            }
            if input(data, op, self.back_slot) == Some(vn) {
                let o = out(data, op).ok_or("phi without output")?;
                if data.vbank().get(o).unwrap().get_high() != v.get_high() {
                    return Err("phi high");
                }
                return Ok((input(data, op, self.entry_slot).ok_or("phi input")?, o));
            }
        }
        Err("no value at the head")
    }

    /// Whether the latch expression `a` (in `L`) evaluated on entry equals `b`.
    fn same(&mut self, a: VarnodeId, b: VarnodeId, depth: u32) -> Verdict<()> {
        let data = self.data;
        if depth > 32 {
            return Err("deep expression");
        }
        let av = data.vbank().get(a).unwrap();
        if av.is_constant() {
            return (canon(data, b) == Key::Const(av.get_offset() & calc_mask(av.get_size()), av.get_size()))
                .then_some(())
                .ok_or("constant differs");
        }
        if let Some(d) = av.get_def().filter(|d| self.tree.contains(d)) {
            if code(data, d) == OpCode::CPUI_COPY {
                return self.same(input(data, d, 0).unwrap(), b, depth + 1);
            }
            let Key::Vn(bc) = canon(data, b) else { return Err("constant against an expression") };
            let bd = data.vbank().get(bc).unwrap().get_def().ok_or("entry value is not computed")?;
            let c = code(data, d);
            if code(data, bd) != c
                || num_input(data, bd) != num_input(data, d)
                || data.vbank().get(bc).unwrap().get_size() != av.get_size()
            {
                return Err("operation differs");
            }
            if c == OpCode::CPUI_LOAD {
                let sa = data.vbank().get(input(data, d, 0).unwrap()).unwrap().get_offset();
                let sb = data.vbank().get(input(data, bd, 0).unwrap()).unwrap().get_offset();
                if sa != sb {
                    return Err("load space differs");
                }
            }
            self.entry_ops.push(bd);
            let start = usize::from(c == OpCode::CPUI_LOAD);
            for s in start as i32..num_input(data, d) {
                self.same(input(data, d, s).unwrap(), input(data, bd, s).unwrap(), depth + 1)?;
            }
            return Ok(());
        }
        let (e, _) = self.at_head(a)?;
        (canon(data, e) == canon(data, b)).then_some(()).ok_or("leaf differs")
    }

    /// The latch expression `a` on entry, as a constant, when every value it
    /// reads is a constant and its loads read read-only image bytes.
    fn eval(&self, a: VarnodeId, depth: u32) -> Option<u64> {
        let data = self.data;
        if depth > 32 {
            return None;
        }
        let av = data.vbank().get(a).unwrap();
        let size = av.get_size();
        let mask = calc_mask(size);
        if av.is_constant() {
            return Some(av.get_offset() & mask);
        }
        let Some(d) = av.get_def().filter(|d| self.tree.contains(d)) else {
            let (e, _) = self.at_head(a).ok()?;
            return constant_value(data, e, 0);
        };
        let arg = |s: i32| self.eval(input(data, d, s).unwrap(), depth + 1);
        let insize = |s: i32| data.vbank().get(input(data, d, s).unwrap()).unwrap().get_size();
        let v = match code(data, d) {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => arg(0)?,
            OpCode::CPUI_INT_SEXT => {
                let bits = insize(0) * 8;
                let x = arg(0)?;
                if bits < 64 && (x >> (bits - 1)) & 1 == 1 { x | !calc_mask(insize(0)) } else { x }
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => arg(0)?.wrapping_add(arg(1)?),
            OpCode::CPUI_INT_SUB => arg(0)?.wrapping_sub(arg(1)?),
            OpCode::CPUI_INT_MULT => arg(0)?.wrapping_mul(arg(1)?),
            OpCode::CPUI_PTRADD => arg(0)?.wrapping_add(arg(1)?.wrapping_mul(arg(2)?)),
            OpCode::CPUI_INT_LEFT => {
                let s = arg(1)?;
                if s >= 64 { 0 } else { arg(0)? << s }
            }
            OpCode::CPUI_LOAD => {
                let idx = data.vbank().get(input(data, d, 0).unwrap()).unwrap().get_offset();
                let arch = data.get_arch();
                let space = arch.manage().get_space(idx as i32)?.clone();
                let off = arg(1)?;
                let addr = kuna_base::address::Address::new(std::rc::Rc::clone(&space), off);
                let usepoint = kuna_base::address::Address::new_invalid();
                if size <= 0
                    || size > 8
                    || arch.query_global_properties(&addr, size, &usepoint) & crate::varnode::varnode_flags::readonly == 0
                {
                    return None;
                }
                let mut bytes = vec![0u8; size as usize];
                arch.loader_fill(&mut bytes, &addr).ok()?;
                if space.is_big_endian() {
                    bytes.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b))
                } else {
                    bytes.iter().rev().fold(0u64, |acc, &b| (acc << 8) | u64::from(b))
                }
            }
            _ => return None,
        };
        Some(v & mask)
    }
}

/// Collect the operations of the expression `op` prints (its implied inputs),
/// all inside `l`; `leaves` gets every `(op, slot, vn)` read of a variable.
fn collect(
    data: &Funcdata,
    op: OpId,
    l: BlockId,
    tree: &mut BTreeSet<OpId>,
    leaves: &mut Vec<(OpId, i32, VarnodeId)>,
    depth: u32,
) -> Verdict<()> {
    if depth > 32 {
        return Err("deep expression");
    }
    let c = code(data, op);
    if effectful(c)
        || matches!(
            c,
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_CPOOLREF | OpCode::CPUI_SEGMENTOP
        )
    {
        return Err("op kind");
    }
    if parent(data, op) != l {
        return Err("expression outside the latch");
    }
    if data.obank().get(op).unwrap().not_printed() {
        return Err("unprinted op");
    }
    tree.insert(op);
    let start = i32::from(c == OpCode::CPUI_LOAD);
    for s in start..num_input(data, op) {
        let v = input(data, op, s).ok_or("missing input")?;
        if data.vbank().get(v).unwrap().is_constant() {
            continue;
        }
        if implied(data, v) {
            if readers(data, v) != 1 {
                return Err("shared expression");
            }
            collect(data, data.vbank().get(v).unwrap().get_def().unwrap(), l, tree, leaves, depth + 1)?;
        } else {
            leaves.push((op, s, v));
        }
    }
    Ok(())
}

/// The constant `vn` holds, when its definitions down to constants are plain
/// arithmetic.
fn constant_value(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<u64> {
    let v = data.vbank().get(vn).unwrap();
    let mask = calc_mask(v.get_size());
    if v.is_constant() {
        return Some(v.get_offset() & mask);
    }
    if depth > 8 || v.is_volatile() {
        return None;
    }
    let d = v.get_def()?;
    let arg = |s: i32| constant_value(data, input(data, d, s)?, depth + 1);
    let r = match code(data, d) {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT => arg(0)?,
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => arg(0)?.wrapping_add(arg(1)?),
        OpCode::CPUI_INT_SUB => arg(0)?.wrapping_sub(arg(1)?),
        OpCode::CPUI_PTRADD => arg(0)?.wrapping_add(arg(1)?.wrapping_mul(arg(2)?)),
        _ => return None,
    };
    Some(r & mask)
}

fn loop_body(data: &Funcdata, h: BlockId, l: BlockId) -> BTreeSet<BlockId> {
    let g = data.bblocks_ref();
    let mut body: BTreeSet<BlockId> = BTreeSet::from([h]);
    let mut work = vec![l];
    while let Some(b) = work.pop() {
        if body.insert(b) {
            let blk = g.block(b);
            work.extend((0..blk.size_in()).map(|i| blk.get_in(i)));
        }
    }
    body
}

fn plan(data: &Funcdata, h: BlockId) -> Verdict<Plan> {
    let g = data.bblocks_ref();
    let hb = g.block(h);
    if hb.size_in() != 2 {
        return Err("header arity");
    }
    let (back_slot, entry_slot) = match (hb.is_back_edge_in(0), hb.is_back_edge_in(1)) {
        (false, true) => (1, 0),
        (true, false) => (0, 1),
        _ => return Err("not one back edge"),
    };
    if hb.is_irreducible_in(0) || hb.is_irreducible_in(1) {
        return Err("irreducible");
    }
    let (l, p) = (hb.get_in(back_slot), hb.get_in(entry_slot));
    if l == h || p == h || l == p || g.block(l).size_out() != 1 || g.block(p).size_out() != 1 {
        return Err("edge shape");
    }
    let body = loop_body(data, h, l);
    if body.contains(&p) {
        return Err("entry inside the loop");
    }
    // The latch's last statement.
    let ops = data.bb_ops(l);
    let mut k = ops.len();
    if k > 0 && code(data, ops[k - 1]) == OpCode::CPUI_BRANCH {
        k -= 1;
    }
    if k == 0 {
        return Err("empty latch");
    }
    let stmt = ops[k - 1];
    let vb = out(data, stmt).ok_or("no output")?;
    if !register_held(data, vb) || data.vbank().get(vb).unwrap().is_implied() {
        return Err("output storage");
    }
    let mut tree = BTreeSet::new();
    let mut leaves = Vec::new();
    collect(data, stmt, l, &mut tree, &mut leaves, 0)?;
    // V's phi in H, fed only by the two definitions.
    if readers(data, vb) != 1 {
        return Err("latch value read elsewhere");
    }
    let phi = data.vbank().get(vb).unwrap().descend_iter().next().unwrap();
    if code(data, phi) != OpCode::CPUI_MULTIEQUAL || parent(data, phi) != h || input(data, phi, back_slot) != Some(vb) {
        return Err("no phi");
    }
    let va = input(data, phi, entry_slot).ok_or("phi input")?;
    if va == vb || readers(data, va) != 1 {
        return Err("entry value read elsewhere");
    }
    let def = data.vbank().get(va).unwrap().get_def().ok_or("entry value is an input")?;
    if parent(data, def) != p || code(data, def) == OpCode::CPUI_MULTIEQUAL || code(data, def) == OpCode::CPUI_INDIRECT {
        return Err("entry definition outside the preheader");
    }
    let phi_out = out(data, phi).ok_or("phi output")?;
    if data.vbank().get(phi_out).unwrap().get_high() != data.vbank().get(vb).unwrap().get_high() {
        return Err("phi high");
    }

    let mut cx = Ctx {
        data,
        h,
        p,
        entry_slot,
        back_slot,
        body,
        tree,
        entry_ops: Vec::new(),
        reads_memory: false,
    };
    cx.reads_memory = cx.tree.iter().any(|&o| code(data, o) == OpCode::CPUI_LOAD)
        || leaves.iter().any(|&(_, _, v)| !register_held(data, v) && !data.vbank().get(v).unwrap().is_constant());
    let mut subst = Vec::new();
    for &(op, slot, v) in &leaves {
        let (_, at) = cx.at_head(v)?;
        if at != v {
            subst.push((op, slot, at));
        }
    }

    // On entry the expression computes the definition's value.
    if let Err(why) = cx.same(vb, va, 0) {
        let size = data.vbank().get(vb).unwrap().get_size();
        match (canon(data, va), cx.eval(vb, 0)) {
            (Key::Const(c, s), Some(v)) if s == size && c == v => {}
            _ => return Err(why),
        }
    } else if cx.reads_memory {
        // Nothing between the entry computation and the loop writes memory.
        cx.entry_ops.push(def);
        if cx.entry_ops.iter().any(|&o| parent(data, o) != cx.p) {
            return Err("entry expression outside the preheader");
        }
        let first = cx.entry_ops.iter().map(|&o| order(data, o)).min().unwrap();
        let mine: BTreeSet<OpId> = cx.entry_ops.iter().copied().collect();
        if data.bb_ops(cx.p).into_iter().any(|o| order(data, o) > first && !mine.contains(&o) && writes_memory(data, o)) {
            return Err("memory written before the loop");
        }
    }

    // Nothing the latch keeps after the expression's first op writes memory.
    let moved: Vec<OpId> = ops[..k].iter().copied().filter(|o| cx.tree.contains(o)).collect();
    if cx.reads_memory {
        let first = order(data, moved[0]);
        if ops[..k].iter().any(|&o| order(data, o) > first && !cx.tree.contains(&o) && writes_memory(data, o)) {
            return Err("memory written in the latch");
        }
    }
    Ok(Plan { h, l, phi, def, moved, subst })
}

fn order(data: &Funcdata, op: OpId) -> u32 {
    data.obank().get(op).unwrap().get_seq_num().get_order()
}

/// Destroy `op` and the implied expression only it read.
fn destroy_expression(data: &mut Funcdata, op: OpId) {
    let ins: Vec<VarnodeId> = (0..num_input(data, op)).filter_map(|s| input(data, op, s)).collect();
    data.op_destroy(op);
    for v in ins {
        let Some(vn) = data.vbank().get(v) else { continue };
        if vn.is_constant() || !vn.is_implied() || !vn.has_no_descend() {
            continue;
        }
        if let Some(d) = vn.get_def() {
            let c = code(data, d);
            if !effectful(c) && c != OpCode::CPUI_MULTIEQUAL && c != OpCode::CPUI_INDIRECT {
                destroy_expression(data, d);
            }
        }
    }
}

fn execute(data: &mut Funcdata, plan: &Plan) {
    for &(op, slot, vn) in &plan.subst {
        data.op_set_input(op, vn, slot).expect("headsink: opSetInput");
    }
    for &op in plan.moved.iter().rev() {
        data.op_uninsert(op);
        data.op_insert_begin(op, plan.h);
    }
    let stmt = *plan.moved.last().unwrap();
    let vb = out(data, stmt).unwrap();
    let phi_out = out(data, plan.phi).unwrap();
    data.total_replace(phi_out, vb).expect("headsink: totalReplace");
    data.op_destroy(plan.phi);
    destroy_expression(data, plan.def);
    let mut touched: Vec<VarnodeId> = vec![vb];
    for &op in &plan.moved {
        touched.extend((0..num_input(data, op)).filter_map(|s| input(data, op, s)));
    }
    for v in touched {
        if let Some(vn) = data.vbank_mut().get_mut(v) {
            vn.mark_cover_dirty();
        }
    }
    if data.bb_is_do_nothing(plan.l) {
        data.bblocks_mut().block_mut(plan.l).set_delayed_donothing();
    }
}
