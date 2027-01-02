//! The twin's own stack frame. The matcher leaves the instructions that set it
//! up out of the pairs, so each is checked here for being only that.

use std::collections::BTreeMap;

use kuna_num::opcodes::OpCode;

use super::effects::{Bytes, Effect, Facts};
use crate::p8_structure::kuna_outlinetwin::{Body, Inst};

/// A part of the frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A register's value from before the twin.
    Saved(u64),
    /// Bytes nothing is known of.
    Room(u64),
}

#[derive(Clone, Default)]
struct Frame {
    parts: Vec<Part>,
    /// Of the registers a call keeps and RAX, those written since the entry.
    changed: Bytes,
}

impl Frame {
    fn lower(&mut self, n: u64) {
        match self.parts.last_mut() {
            Some(Part::Room(m)) => *m += n,
            _ => self.parts.push(Part::Room(n)),
        }
    }
    fn raise(&mut self, n: u64) -> bool {
        match self.parts.last_mut() {
            Some(Part::Room(m)) if *m > n => *m -= n,
            Some(Part::Room(m)) if *m == n => {
                self.parts.pop();
            }
            _ => return n == 0,
        }
        true
    }
}

/// Follow the twin's frame along its paths. Each push must save a register a
/// call keeps, unchanged since the twin's entry, and each pop must put the same
/// one back. Any other push hands a call an argument the proof compares with
/// nothing.
pub(super) fn check(facts: &Facts, twin: &Body, effects: &[Effect]) -> Result<(), String> {
    let (sp, regs) = (facts.sp, facts.regs);
    let index: BTreeMap<u64, usize> = twin.insts.iter().enumerate().map(|(x, i)| (i.addr, x)).collect();
    let mut frames: BTreeMap<usize, Frame> = BTreeMap::new();
    let Some(&first) = index.get(&twin.entry) else { return Err("its twin does not decode".into()) };
    frames.insert(first, Frame::default());
    let mut todo = vec![first];
    while let Some(x) = todo.pop() {
        let (i, mut f) = (&twin.insts[x], frames[&x].clone());
        let has = |opc: OpCode| i.ops.iter().any(|o| o.opc == opc);
        if sp.is_frame(i) {
            let fits = if has(OpCode::CPUI_STORE) {
                let Some(r) = pushed(facts, i) else { return Err(format!("the twin passes an argument on the stack at 0x{:x}", i.addr)) };
                let saves = (r..r + 8).all(|b| regs.kept.contains(b) && !f.changed.contains(b));
                // RAX as the twin starts holds no argument: the push aligns the stack.
                let aligns = regs.rax.contains(r) && !f.changed.contains(r);
                if saves {
                    f.parts.push(Part::Saved(r));
                } else if aligns {
                    f.lower(8);
                }
                if !saves && !aligns {
                    return Err(format!("the twin passes an argument on the stack at 0x{:x}", i.addr));
                }
                true
            } else if has(OpCode::CPUI_LOAD) {
                let out = i.ops.iter().filter_map(|o| o.out.as_ref()).find(|v| sp.class(v) == 2 && !sp.is_sp(v));
                match (out, f.parts.last()) {
                    (Some(v), Some(&Part::Saved(r))) if v.offset == r && v.size == 8 => {
                        f.parts.pop();
                        f.changed = f.changed.minus(&super::effects::range(r, 8));
                        true
                    }
                    (Some(v), Some(Part::Room(_))) if v.size == 8 && regs.scratch.contains(v.offset) => f.raise(8),
                    _ => false,
                }
            } else {
                i.ops.iter().filter(|o| o.out.as_ref().is_some_and(|v| sp.is_sp(v))).all(|o| {
                    let Some(c) = o.ins.get(1).map(|c| c.offset as i64) else { return false };
                    let down = if o.opc == OpCode::CPUI_INT_SUB { c } else { -c };
                    if down >= 0 {
                        f.lower(down as u64);
                        true
                    } else {
                        f.raise(down.unsigned_abs())
                    }
                })
            };
            if !fits {
                return Err(format!("the twin's stack frame is not a plain one at 0x{:x}", i.addr));
            }
        } else {
            f.changed.union(&effects[x].writes.and(&regs.kept));
            f.changed.union(&effects[x].writes.and(&regs.rax));
        }
        let next = sp.successors(i);
        if (i.returns() || next.iter().any(|t| !index.contains_key(t))) && (!f.parts.is_empty() || !f.changed.and(&regs.kept).is_empty()) {
            return Err(format!("the twin does not put its stack frame back at 0x{:x}", i.addr));
        }
        for y in next.iter().filter_map(|t| index.get(t).copied()) {
            let merged = match frames.get(&y) {
                None => f.clone(),
                Some(old) if old.parts != f.parts => return Err("the twin's stack frame differs between its paths".into()),
                Some(old) => {
                    let mut m = old.clone();
                    if !m.changed.union(&f.changed) {
                        continue;
                    }
                    m
                }
            };
            frames.insert(y, merged);
            todo.push(y);
        }
    }
    Ok(())
}

/// The register an instruction pushes whole.
fn pushed(facts: &Facts, i: &Inst) -> Option<u64> {
    let mut read = i.ops.iter().flat_map(|o| &o.ins).filter(|v| facts.sp.class(v) == 2 && !facts.sp.is_sp(v));
    let first = read.next().filter(|v| v.size == 8)?;
    read.all(|v| v.offset == first.offset).then_some(first.offset)
}
