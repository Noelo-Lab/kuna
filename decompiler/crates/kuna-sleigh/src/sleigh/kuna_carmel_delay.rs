//! Carmel's partial issue composition rejects effects whose timing is not modeled.

use std::ops::Range;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype::IPTR_CONSTANT;
use kuna_num::opcodes::OpCode;

use super::{ContextDatabase, ParserContext, PcodeCacher, PcodeData, Sleigh};

impl Sleigh {
    pub(super) fn uses_carmel_issues(&self) -> bool {
        self.base.base.get_alignment() == 3
            && self.base.manager.get_default_code_space().is_some_and(|space| {
                space.get_word_size() == 3 && space.get_name() == "code"
            })
            && self.context_db.borrow().get_variable(b"carmel_issue").is_ok()
    }

    pub(super) fn carmel_counted_delay(&self, pos: &ParserContext) -> bool {
        self.context_db.borrow().get_variable(b"carmel_counted_delay")
            .is_ok_and(|field| field.get_value(&pos.context) != 0)
    }

    pub(super) fn carmel_split_delay(&self, pos: &ParserContext) -> bool {
        self.context_db.borrow().get_variable(b"carmel_split_delay")
            .is_ok_and(|field| field.get_value(&pos.context) != 0)
    }

    pub(super) fn check_carmel_fetch(&self, addr: &Address) -> KunaResult<()> {
        if self.base.base.get_alignment() == 3
            && matches!(self.context_db.borrow().get_variable_value(b"carmel_bad_fetch", addr), Ok(1))
        {
            return Err(KunaError::bad_data("Carmel fetch rejected before issue"));
        }
        Ok(())
    }
}

/// Decode just the delayed issue, not the fused two-issue DATA schedule.
pub(super) fn select_single_issue(db: &dyn ContextDatabase, pos: &mut ParserContext) {
    if let Ok(field) = db.get_variable(b"carmel_single_issue") {
        field.set_value(&mut pos.context, 1);
    }
}

/// The one memory-bearing delay range that may share a simple transfer.
#[derive(Default)]
pub(super) struct DelayUops {
    memory_slot: Option<Range<usize>>,
    data_refill: Option<[usize; 4]>,
}

impl DelayUops {
    pub(super) fn record(
        &mut self,
        engine: &Sleigh,
        cache: &PcodeCacher,
        start: usize,
        multiple_issues: bool,
        length: i32,
    ) -> KunaResult<()> {
        let slot = &cache.issued[start..];
        let typed_delay = multiple_issues && cache.issued.get(start.wrapping_sub(1))
            .is_some_and(|op| marker_value(engine, cache, op, b"carmel_data_delay") == Some(0));
        if typed_delay && slot.iter().any(memory) {
            let mut clocks = slot.iter().enumerate().filter_map(|(i, op)|
                delay_admission(engine, cache, op).then_some(i));
            let (Some(first), Some(last), None) = (clocks.next(), clocks.next(), clocks.next())
            else { return Err(unsupported(length)); };
            let mut stores = slot.iter().enumerate().filter(|(_, op)| memory(op));
            let Some((store, access)) = stores.next() else { return Err(unsupported(length)); };
            if stores.next().is_some() || store <= first + 1 || store >= last
                || access.opc != OpCode::CPUI_STORE
                || !typed_store(engine, cache, &slot[store - 1], access) {
                return Err(unsupported(length));
            }
            self.data_refill = Some([start - 1, start + first, start + store, start + last]);
        }
        let external_flow = |op: &PcodeData| match op.opc {
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => op
                .invar
                .and_then(|i| cache.pool[i].space.as_ref())
                .is_none_or(|space| space.get_type() != IPTR_CONSTANT),
            OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND
            | OpCode::CPUI_RETURN => true,
            OpCode::CPUI_CALLOTHER => !delay_admission(engine, cache, op)
                && userop_is(engine, cache, op, b"carmel_wb_data_commit").is_none(),
            _ => false,
        };
        if slot.iter().any(external_flow) {
            return Err(unsupported(length));
        }
        if slot.iter().any(memory) {
            if (multiple_issues && self.data_refill.is_none()) || self.memory_slot.is_some()
                || slot.iter().enumerate().any(|(i, op)| {
                    userop_is(engine, cache, op, b"carmel_wb_data_commit").is_some()
                        && slot.get(i + 1).is_none_or(|store| !typed_store(engine, cache, op, store))
                })
            {
                return Err(unsupported(length));
            }
            self.memory_slot = Some(start..cache.issued.len());
        }
        Ok(())
    }

    /// After the parent template is complete, late stores and repeat backedges
    /// are visible. They have no modeled DATA ordering relative to the slot.
    pub(super) fn validate(&self, engine: &Sleigh, cache: &PcodeCacher, length: i32) -> KunaResult<()> {
        if let Some(critical) = self.data_refill {
            let [marker, branch] = &cache.issued[cache.issued.len().saturating_sub(2)..] else {
                return Err(unsupported(length));
            };
            let bubbles = match branch.opc {
                OpCode::CPUI_BRANCH => 1,
                OpCode::CPUI_CBRANCH => 2,
                _ => return Err(unsupported(length)),
            };
            if critical[3] >= cache.issued.len() - 2
                || marker_value(engine, cache, marker, b"carmel_data_delay") != Some(bubbles)
                || branch.invar.and_then(|invar| cache.pool[invar].space.as_ref())
                    .is_none_or(|space| space.get_type() == IPTR_CONSTANT) {
                return Err(unsupported(length));
            }
            // Local p-code edges must not skip or repeat a slot clock or
            // the reserved store. The terminal transfer is external.
            let refill = cache.issued.len() - 2;
            if cache.label_refs.iter().any(|reference| {
                let from = reference.calling_index;
                let label = cache.pool[reference.dataptr].offset as usize;
                let Some(&to) = cache.labels.get(label) else { return false; };
                let to = to as usize;
                matches!(cache.issued[from].opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
                    && critical.into_iter().chain([refill]).any(|mark|
                        (from < mark && mark < to) || (to <= mark && mark <= from))
            }) {
                return Err(unsupported(length));
            }
        }
        let Some(slot) = &self.memory_slot else { return Ok(()); };
        if cache.issued[..slot.start].iter().chain(&cache.issued[slot.end..]).any(memory)
            || cache.label_refs.iter().any(|reference| {
                let from = reference.calling_index;
                let label = cache.pool[reference.dataptr].offset as usize;
                let Some(&to) = cache.labels.get(label) else { return false; };
                let to = to as usize;
                matches!(cache.issued[from].opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
                    && to <= from && to < slot.end && from >= slot.start
                    && (!slot.contains(&from) || !slot.contains(&to))
            })
        {
            return Err(unsupported(length));
        }
        Ok(())
    }
}

fn userop_is(engine: &Sleigh, cache: &PcodeCacher, op: &PcodeData, name: &[u8]) -> Option<usize> {
    let input = op.invar?;
    let selector = &cache.pool[input];
    (op.opc == OpCode::CPUI_CALLOTHER && op.outvar.is_none()
        && selector.space.as_ref().is_some_and(|space| space.get_type() == IPTR_CONSTANT)
        && engine.base.get_user_op_names().get(selector.offset as usize)
            .is_some_and(|candidate| candidate.as_slice() == name)).then_some(input)
}

fn delay_admission(engine: &Sleigh, cache: &PcodeCacher, op: &PcodeData) -> bool {
    op.isize == 2 && userop_is(engine, cache, op, b"carmel_delay_slot_admission")
        .is_some_and(|input| cache.pool[input + 1].size == 1)
}

fn marker_value(engine: &Sleigh, cache: &PcodeCacher, op: &PcodeData, name: &[u8]) -> Option<u64> {
    let input = userop_is(engine, cache, op, name)?;
    let value = cache.pool.get(input + 1)?;
    (op.isize == 2 && value.size == 1
        && value.space.as_ref()?.get_type() == IPTR_CONSTANT).then_some(value.offset)
}

fn typed_store(engine: &Sleigh, cache: &PcodeCacher, marker: &PcodeData, store: &PcodeData) -> bool {
    let Some(mark) = userop_is(engine, cache, marker, b"carmel_wb_data_commit") else { return false; };
    let Some(input) = store.invar else { return false; };
    if marker.isize != 4 || store.opc != OpCode::CPUI_STORE || store.isize != 3 {
        return false;
    }
    let same = |n: usize| {
        let (a, b) = (&cache.pool[mark + n], &cache.pool[input + n]);
        a.size == 2 && b.size == 2 && a.offset == b.offset
            && a.space.as_ref().zip(b.space.as_ref()).is_some_and(|(a, b)| a.get_index() == b.get_index())
    };
    let width = &cache.pool[mark + 3];
    let space = &cache.pool[input];
    width.size == 1 && width.offset == 1
        && width.space.as_ref().is_some_and(|space| space.get_type() == IPTR_CONSTANT)
        && space.space.as_ref().is_some_and(|space| space.get_type() == IPTR_CONSTANT)
        && engine.base.manager.get_space_by_name("data")
            .is_some_and(|data| space.offset == data.get_index() as u64)
        && same(1) && same(2)
}

fn memory(op: &PcodeData) -> bool {
    matches!(op.opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
}

fn unsupported(length: i32) -> KunaError {
    KunaError::unimpl("Unsupported Carmel delay issue effects", length)
}
