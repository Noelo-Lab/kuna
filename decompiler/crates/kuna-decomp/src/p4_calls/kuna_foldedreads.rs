use std::cmp::Reverse;
use std::collections::BTreeSet;

use kuna_base::address::{calc_mask, Address};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode::*;
use smallvec::SmallVec;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::fspec::ParamActive;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::kuna_mba::classes::{Class, Classes};
use crate::kuna_residuerules::{devirtualized_only, same_value, SAME_DEPTH};
use crate::kuna_spillargtrial::stack_pointer_storage;
use crate::op::PcodeOp;

const LINEAR_STEPS: usize = 256;
const ADDRESS_DEPTH: usize = 32;
const LITERAL_DEPTH: usize = 4;
const SCAN_BUDGET: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct FoldedReads {
    folding: bool,
    scanned: usize,
    walked: FxHashSet<VarnodeId>,
    storage: BTreeSet<(Address, int4)>,
}

#[derive(Default)]
struct Likeness {
    classes: Classes,
    #[cfg(test)]
    compared: usize,
}

#[derive(Clone, Copy)]
struct Written {
    start: u64,
    end: u64,
    value: VarnodeId,
}

impl Written {
    fn at(fd: &Funcdata, at: &Address, value: VarnodeId) -> Option<Self> {
        let start = at.get_offset();
        let end = start.saturating_add(fd.vbank().get(value)?.get_size() as u64);
        Some(Self { start, end, value })
    }
}

#[derive(Default)]
struct Stores {
    decoded: FxHashMap<OpId, Option<Written>>,
    #[cfg(test)]
    decodes: usize,
}

impl Stores {
    fn written_by(&mut self, fd: &Funcdata, id: OpId, store: &PcodeOp) -> Option<Written> {
        *self.decoded.entry(id).or_insert_with(|| {
            #[cfg(test)]
            {
                self.decodes += 1;
            }
            Written::at(fd, &entry_slot(fd, store.get_in(1)?)?, store.get_in(2)?)
        })
    }
}

impl FoldedReads {
    fn walk(&mut self, fd: &Funcdata, mut pending: Vec<VarnodeId>) {
        let mut likeness = Likeness::default();
        let mut stores = Stores::default();
        while let Some(vn) = pending.pop() {
            let Some(v) = fd.vbank().get(vn) else {
                continue;
            };
            if v.is_constant() || v.get_consume() == 0 || !self.walked.insert(vn) {
                continue;
            }
            if v.is_input() {
                self.storage.insert((v.get_addr().clone(), v.get_size()));
                continue;
            }
            let Some(def) = v.get_def() else {
                continue;
            };
            let Some(op) = fd.obank().get(def) else {
                continue;
            };
            let slot = (op.code() == CPUI_LOAD)
                .then(|| op.get_in(1).and_then(|at| entry_slot(fd, at)))
                .flatten();
            match slot {
                Some(slot) => {
                    pending.extend(self.load_from_stack(fd, &mut stores, def, slot, v.get_size()))
                }
                None => pending.extend(depends_on(fd, &mut likeness, vn, op)),
            }
        }
    }

    fn load_from_stack(
        &mut self,
        fd: &Funcdata,
        stores: &mut Stores,
        load: OpId,
        slot: Address,
        width: int4,
    ) -> Vec<VarnodeId> {
        let mut stored = Vec::new();
        let mut reads_entry_value = false;
        let mut entered = FxHashSet::default();
        let Some(block) = fd.obank().get(load).and_then(|op| op.get_parent()) else {
            return stored;
        };
        let mut paths = vec![(block, previous(fd, load))];
        while let Some((block, mut cursor)) = paths.pop() {
            loop {
                let Some(op) = cursor else {
                    let node = fd.bblocks_ref().block(block);
                    reads_entry_value |= node.is_entry_point() || node.size_in() == 0;
                    paths.extend(
                        (0..node.size_in())
                            .map(|i| node.get_in(i))
                            .filter(|&from| entered.insert(from))
                            .map(|from| (from, fd.bb_op_tail(from))),
                    );
                    break;
                };
                if self.scanned >= SCAN_BUDGET {
                    return stored;
                }
                self.scanned += 1;
                if let Some((value, covers)) = stored_into(fd, stores, op, &slot, width) {
                    stored.push(value);
                    if covers {
                        break;
                    }
                }
                cursor = previous(fd, op);
            }
        }
        if reads_entry_value {
            self.storage.insert((slot, width));
        }
        stored
    }
}

pub(crate) fn record(fd: &mut Funcdata, folded: VarnodeId) {
    if !fd.get_arch().deobfuscate_mba || devirtualized_only(fd) {
        return;
    }
    let mut reads = std::mem::take(&mut fd.kuna_folded_reads);
    reads.folding = true;
    reads.walk(fd, vec![folded]);
    fd.kuna_folded_reads = reads;
}

pub(crate) fn record_removed_blocks(fd: &mut Funcdata, blocks: &[BlockId]) {
    if !fd.kuna_folded_reads.folding {
        return;
    }
    let read: Vec<VarnodeId> = blocks
        .iter()
        .flat_map(|&block| fd.bb_ops(block))
        .filter_map(|op| fd.obank().get(op))
        .filter(|op| !op.is_marker() && !op.is_call() && op.code() != CPUI_RETURN)
        .filter(|op| !keeps_its_storage(fd, op))
        .flat_map(|op| match op.get_out() {
            Some(out) => vec![out],
            None => inputs(op).collect(),
        })
        .collect();
    let mut reads = std::mem::take(&mut fd.kuna_folded_reads);
    reads.walk(fd, read);
    fd.kuna_folded_reads = reads;
}

fn keeps_its_storage(fd: &Funcdata, op: &PcodeOp) -> bool {
    let storage = |vn| {
        fd.vbank()
            .get(vn)
            .map(|v| (v.get_addr().clone(), v.get_size()))
    };
    op.code() == CPUI_COPY
        && op
            .get_in(0)
            .zip(op.get_out())
            .is_some_and(|(input, out)| storage(input) == storage(out))
}

pub(crate) fn mark(fd: &Funcdata, active: &mut ParamActive) {
    let mut reads: Vec<_> = fd.kuna_folded_reads.storage.iter().collect();
    if reads.is_empty() {
        return;
    }
    reads.sort_by_key(|&&(_, size)| Reverse(size));
    for (addr, size) in reads {
        crate::kuna_homespill::activate(fd, active, addr, *size);
    }
    crate::kuna_varargsave::mark_unnamed(fd, active);
}

fn previous(fd: &Funcdata, op: OpId) -> Option<OpId> {
    fd.obank().get(op)?.basic_neighbours().0
}

fn stored_into(
    fd: &Funcdata,
    stores: &mut Stores,
    id: OpId,
    slot: &Address,
    width: int4,
) -> Option<(VarnodeId, bool)> {
    let op = fd.obank().get(id)?;
    let Written { start, end, value } = if op.code() == CPUI_STORE {
        stores.written_by(fd, id, op)?
    } else {
        let out = op.get_out()?;
        let at = fd.vbank().get(out)?.get_addr();
        if at.get_space()?.get_index() != slot.get_space()?.get_index() {
            return None;
        }
        Written::at(fd, at, out)?
    };
    let wanted = slot.get_offset();
    let wanted_end = wanted.saturating_add(width as u64);
    (start < wanted_end && wanted < end).then_some((value, start <= wanted && wanted_end <= end))
}

fn inputs(op: &PcodeOp) -> impl Iterator<Item = VarnodeId> + '_ {
    (0..op.num_input()).filter_map(|slot| op.get_in(slot))
}

fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let v = fd.vbank().get(vn)?;
    v.is_constant().then(|| v.get_offset())
}

fn depends_on(
    fd: &Funcdata,
    likeness: &mut Likeness,
    out: VarnodeId,
    op: &PcodeOp,
) -> Vec<VarnodeId> {
    let either_is = |value: u64| inputs(op).any(|vn| constant(fd, vn) == Some(value));
    let all_ones = || {
        fd.vbank()
            .get(out)
            .is_some_and(|v| v.get_size() <= 8 && either_is(calc_mask(v.get_size())))
    };
    match op.code() {
        CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER => Vec::new(),
        CPUI_INDIRECT => op.get_in(0).into_iter().collect(),
        CPUI_INT_XOR | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
        | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL
            if cancels_itself(fd, op) =>
        {
            Vec::new()
        }
        CPUI_INT_AND | CPUI_INT_MULT if either_is(0) => Vec::new(),
        CPUI_INT_OR if all_ones() => Vec::new(),
        CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_2COMP => linear_terms(fd, likeness, out),
        CPUI_PIECE => match (op.get_in(0), op.get_in(1)) {
            (Some(high), Some(low)) => {
                let below = fd.vbank().get(low).map_or(0, |v| v.get_size() as u64);
                [(high, below), (low, 0)]
                    .into_iter()
                    .filter(|&(part, below)| !stays_in_place(fd, out, part, below))
                    .map(|(part, _)| part)
                    .collect()
            }
            _ => inputs(op).collect(),
        },
        _ => inputs(op).collect(),
    }
}

fn stays_in_place(fd: &Funcdata, joined: VarnodeId, part: VarnodeId, below: u64) -> bool {
    kept_high_part(fd, part)
        .is_some_and(|skipped| skipped == below || is_stored_at(fd, part, joined, below))
}

fn is_stored_at(fd: &Funcdata, part: VarnodeId, whole: VarnodeId, below: u64) -> bool {
    let (Some(part), Some(whole)) = (fd.vbank().get(part), fd.vbank().get(whole)) else {
        return false;
    };
    let (start, end) = if whole.get_space().is_big_endian() {
        let end = |offset: u64, size: int4| offset.wrapping_add(size as u64);
        (
            end(part.get_offset(), part.get_size()).wrapping_add(below),
            end(whole.get_offset(), whole.get_size()),
        )
    } else {
        (part.get_offset(), whole.get_offset().wrapping_add(below))
    };
    start == end && part.get_space().get_index() == whole.get_space().get_index()
}

fn kept_high_part(fd: &Funcdata, part: VarnodeId) -> Option<u64> {
    let mut kept = None;
    let mut seen = FxHashSet::default();
    let mut pending = vec![part];
    while let Some(vn) = pending.pop() {
        if !seen.insert(vn) {
            continue;
        }
        if seen.len() > ADDRESS_DEPTH {
            return None;
        }
        let v = fd.vbank().get(vn)?;
        let op = fd.obank().get(v.get_def()?)?;
        let from = op.get_in(0)?;
        let merged = match op.code() {
            CPUI_SUBPIECE => {
                let skipped = constant(fd, op.get_in(1)?).filter(|&skipped| skipped > 0)?;
                if !is_stored_at(fd, vn, from, skipped) || *kept.get_or_insert(skipped) != skipped {
                    return None;
                }
                continue;
            }
            CPUI_COPY | CPUI_INDIRECT => vec![from],
            CPUI_MULTIEQUAL => inputs(op).collect(),
            _ => return None,
        };
        let moves = |&from: &VarnodeId| {
            fd.vbank()
                .get(from)
                .is_none_or(|from| from.get_addr() != v.get_addr())
        };
        if merged.iter().any(moves) {
            return None;
        }
        pending.extend(merged);
    }
    kept
}

fn linear_terms(fd: &Funcdata, likeness: &mut Likeness, sum: VarnodeId) -> Vec<VarnodeId> {
    let Some(width) = fd.vbank().get(sum).map(|v| v.get_size()) else {
        return Vec::new();
    };
    let mask = calc_mask(width.min(8));
    let mut factors = Vec::<(VarnodeId, u64)>::new();
    let mut factors_of_class = FxHashMap::<Class, SmallVec<[usize; 1]>>::default();
    let mut pending = vec![(sum, 1u64)];
    let mut steps = LINEAR_STEPS;
    while let Some((vn, factor)) = pending.pop() {
        match (steps > 0).then(|| summands(fd, vn)).flatten() {
            Some(parts) => {
                steps -= 1;
                pending.extend(
                    parts
                        .into_iter()
                        .map(|(part, by)| (part, factor.wrapping_mul(by))),
                );
            }
            None => {
                let alike = factors_of_class
                    .entry(likeness.classes.of(fd, vn))
                    .or_default();
                let known = alike.iter().copied().find(|&at| {
                    #[cfg(test)]
                    {
                        likeness.compared += 1;
                    }
                    same_value(fd, factors[at].0, vn, SAME_DEPTH)
                });
                match known {
                    Some(at) => factors[at].1 = factors[at].1.wrapping_add(factor),
                    None => {
                        alike.push(factors.len());
                        factors.push((vn, factor));
                    }
                }
            }
        }
    }
    factors
        .into_iter()
        .filter(|&(_, factor)| factor & mask != 0)
        .map(|(vn, _)| vn)
        .collect()
}

fn cancels_itself(fd: &Funcdata, op: &PcodeOp) -> bool {
    matches!(
        (op.get_in(0), op.get_in(1)),
        (Some(a), Some(b)) if same_value(fd, copy_source(fd, a), copy_source(fd, b), SAME_DEPTH)
    )
}

fn copy_source(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..ADDRESS_DEPTH {
        let source = fd
            .vbank()
            .get(vn)
            .and_then(|v| fd.obank().get(v.get_def()?))
            .filter(|op| op.code() == CPUI_COPY)
            .and_then(|op| op.get_in(0));
        let Some(source) = source else { break };
        vn = source;
    }
    vn
}

fn summands(fd: &Funcdata, vn: VarnodeId) -> Option<Vec<(VarnodeId, u64)>> {
    let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    let a = op.get_in(0)?;
    Some(match (op.code(), op.get_in(1)) {
        (CPUI_COPY, _) => vec![(a, 1)],
        (CPUI_INT_2COMP, _) => vec![(a, u64::MAX)],
        (CPUI_INT_ADD, Some(b)) => vec![(a, 1), (b, 1)],
        (CPUI_INT_SUB, Some(b)) => vec![(a, 1), (b, u64::MAX)],
        (CPUI_INT_MULT, Some(b)) => vec![(a, constant(fd, b)?)],
        _ => return None,
    })
}

fn entry_slot(fd: &Funcdata, mut at: VarnodeId) -> Option<Address> {
    let sp = stack_pointer_storage(fd)?;
    let stack = fd.get_arch().manage().get_stack_space()?;
    let mut offset = 0u64;
    for _ in 0..ADDRESS_DEPTH {
        let v = fd.vbank().get(at)?;
        if v.is_input() {
            let entry = sp.space.as_ref()?.get_index() == v.get_space().get_index()
                && sp.offset == v.get_offset()
                && sp.size == v.get_size() as u32;
            return entry.then(|| Address::new(stack.clone(), stack.wrap_offset(offset)));
        }
        let op = fd.obank().get(v.get_def()?)?;
        let added = |slot| {
            op.get_in(slot)
                .and_then(|vn| literal(fd, vn, LITERAL_DEPTH))
        };
        let (base, step) = match op.code() {
            CPUI_COPY => (0, 0),
            CPUI_INT_ADD => match added(1) {
                Some(step) => (0, step),
                None => (1, added(0)?),
            },
            CPUI_INT_SUB => (0, added(1)?.wrapping_neg()),
            _ => return None,
        };
        offset = offset.wrapping_add(step);
        at = op.get_in(base)?;
    }
    None
}

fn literal(fd: &Funcdata, vn: VarnodeId, depth: usize) -> Option<u64> {
    if let Some(value) = constant(fd, vn) {
        return Some(value);
    }
    let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    let operand = |slot| literal(fd, op.get_in(slot)?, depth.checked_sub(1)?);
    match op.code() {
        CPUI_COPY => operand(0),
        CPUI_INT_2COMP => Some(operand(0)?.wrapping_neg()),
        CPUI_INT_MULT => Some(operand(0)?.wrapping_mul(operand(1)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
