//! (kuna) Option `typemerge`: which same-typed variables `ActionMergeType`
//! joins. `on` is upstream: any two of one data-type whose live ranges do not
//! intersect. `off` joins none. `evident` joins only values the binary itself
//! shows are one variable: values an unoptimized function keeps in one stack
//! frame slot, and values each read from one address: loaded through the same
//! address expression, or copied out of the same global.

use std::collections::BTreeMap;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{HighVariableId, VarnodeId};
use crate::merge::MergeContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeMerge {
    On,
    Off,
    Evident,
}

impl TypeMerge {
    pub fn parse(p1: &str) -> KunaResult<(TypeMerge, String)> {
        match p1.trim().to_ascii_lowercase().as_str() {
            "on" => Ok((TypeMerge::On, "Same-typed variables with disjoint lifetimes print as one local".to_string())),
            "off" => Ok((TypeMerge::Off, "Same-typed variables with disjoint lifetimes print apart".to_string())),
            "evident" => Ok((
                TypeMerge::Evident,
                "Same-typed variables print as one local only in one frame slot or one reloaded expression".to_string(),
            )),
            other => Err(KunaError::parse(format!("Unknown typemerge value: {other} (expected on, off or evident)"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TypeMerge::On => "on",
            TypeMerge::Off => "off",
            TypeMerge::Evident => "evident",
        }
    }
}

/// An address expression as printed: constants, the variables it reads, and
/// the implied operations between them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Expr {
    Const(u64, int4),
    Var(HighVariableId),
    Op(OpCode, int4, Vec<Expr>),
}

/// Where a value lives that says which variable it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Home {
    Slot(u64, int4),
    Load(Expr),
    Global(HighVariableId),
}

const EXPR_DEPTH: usize = 6;

fn expr(ctx: &dyn MergeContext, vn: VarnodeId, depth: usize) -> Option<Expr> {
    if let Some(c) = ctx.vn_constant_value(vn) {
        return Some(Expr::Const(c, ctx.vn_size(vn)));
    }
    match ctx.vn_def(vn).filter(|_| ctx.vn_is_written(vn) && ctx.vn_is_implied(vn)) {
        Some(op) => {
            if depth == 0 || ctx.op_is_call(op) {
                return None;
            }
            let args = (0..ctx.op_num_input(op))
                .map(|i| ctx.op_in(op, i).and_then(|v| expr(ctx, v, depth - 1)))
                .collect::<Option<Vec<_>>>()?;
            Some(Expr::Op(ctx.op_code(op), ctx.vn_size(vn), args))
        }
        None => ctx.vn_high(vn).map(Expr::Var),
    }
}

fn homes(ctx: &dyn MergeContext, vn: VarnodeId, slots: bool, out: &mut Vec<Home>) {
    if slots {
        out.extend(ctx.vn_stack_homes(vn).into_iter().map(|(offset, size)| Home::Slot(offset, size)));
    }
    let Some(op) = ctx.vn_def(vn).filter(|_| ctx.vn_is_written(vn)) else { return };
    let home = match ctx.op_code(op) {
        OpCode::CPUI_LOAD => ctx.op_in(op, 1).and_then(|a| expr(ctx, a, EXPR_DEPTH)).map(Home::Load),
        OpCode::CPUI_COPY => ctx
            .op_in(op, 0)
            .filter(|&g| ctx.vn_is_persist(g))
            .and_then(|g| ctx.vn_high(g))
            .map(Home::Global),
        _ => None,
    };
    out.extend(home);
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The groups of `highs` (one data-type) that share a home: a stack frame slot
/// of the same offset and size (when `slots`), a load from the same address
/// expression, or a copy of the same global. Each group has at least two
/// members, in `highs` order.
pub fn evident_groups(ctx: &dyn MergeContext, highs: &[HighVariableId], slots: bool) -> Vec<Vec<HighVariableId>> {
    let mut parent: Vec<usize> = (0..highs.len()).collect();
    let mut first: BTreeMap<Home, usize> = BTreeMap::new();
    let mut found = Vec::new();
    for (i, &high) in highs.iter().enumerate() {
        found.clear();
        for k in 0..ctx.high_num_instances(high) {
            homes(ctx, ctx.high_get_instance(high, k), slots, &mut found);
        }
        for home in found.drain(..) {
            match first.get(&home) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    parent[a.max(b)] = a.min(b);
                }
                None => {
                    first.insert(home, i);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<HighVariableId>> = BTreeMap::new();
    for (i, &high) in highs.iter().enumerate() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(high);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}
