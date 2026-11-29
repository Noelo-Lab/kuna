//! Bind Carmel's address-admission, operand-fetch and issue-slot samples before SSA.

use std::{collections::{BTreeMap, BTreeSet, VecDeque}, rc::Rc};

use kuna_base::{address::Address, error::{KunaError, KunaResult}};
use kuna_num::opcodes::OpCode;

use crate::{
    architecture::Architecture, context::{BlockId, OpId, VarnodeId},
    engine_translate::EngineTranslate, flow::VisitedMap, funcdata::Funcdata,
    op::PcodeOp, typeop::type_op_for,
};

use super::kuna_carmel_reset::{AddressAdmission, Execute, IssueEffects, Overlap, issue_edges, lower_control};

#[path = "kuna_carmel_io_address.rs"]
mod io_address;

#[path = "kuna_carmel_program_transfer.rs"]
mod program_transfer;

#[path = "kuna_carmel_selector.rs"]
mod selector;

#[path = "kuna_carmel_speculative_delay.rs"]
mod speculative_delay;

const CLOCKS: usize = 5;
const MATURE_ENTRY: u8 = 1 << CLOCKS;
const ANY_ENTRY_AGE: u8 = (MATURE_ENTRY << 1) - 1;
const FF_UNKNOWN: u8 = 1;
const FF_LIVE: u8 = 2;
const FF_OLDER: u8 = 4;
const WB_WINDOW: u8 = 0b111;
const WB_AGE_ONE: u8 = 0b010;
const WB_AGE_TWO: u8 = 0b100;
const OLDER_WB: u8 = WB_AGE_ONE | WB_AGE_TWO;
const STATUS_ENTRY: u8 = 1;
const STATUS_PUBLISHED: u8 = 2;
const STATUS_UNKNOWN: u8 = 4;
const VAR1_CELL: u32 = 18;
const SLOTTED_CELLS: u32 = 14;
const SLOTTED_ISSUE_CELLS: u32 = (1 << SLOTTED_CELLS) - 1;
const GLOBAL_ISSUE_CELLS: u32 = 0x3c000;
// The global validity bits follow the eight packed slotted banks in Proof.
const GLOBAL_CELL_SHIFT: u32 = 7 * SLOTTED_CELLS;
// The four global positions (112–115) precede the eight VAR1 slot bits.
const VAR1_CELL_SHIFT: u32 = 8 * SLOTTED_CELLS + 4;

#[derive(Clone, Copy)]
struct FfOps {
    capture: u64,
    fetch: u64,
    execute: u64,
    late_tick: u64,
    visibility: u64,
}

#[derive(Clone, Copy)]
struct DataOps {
    reserve: u64,
    commit: u64,
    older: Option<u64>,
    conflict: Option<u64>,
    delay: Option<u64>,
    late_address: Option<u64>,
    indexed_address: Option<u64>,
}

#[derive(Clone, Copy)]
struct StatusOps {
    read: u64,
    publish: u64,
    restore: u64,
    redirect: u64,
}

#[derive(Clone, Copy)]
struct CellOps {
    read: u64,
    write: u64,
    write_inc: Option<u64>,
    write_copy_va2: Option<u64>,
    tick: u64,
}

pub(crate) struct PhaseDecode<'a> {
    arch: &'a Architecture,
    translate: &'a dyn EngineTranslate,
    word: usize,
    saved: (u32, u32),
    tick: u64,
    admission: u64,
    entry_admission: Option<u64>,
    redirect: Option<u64>,
    delay_tick: Option<u64>,
    delay_mask: Option<u64>,
    fixed_read_tick: Option<u64>,
    fixed_load: Option<u64>,
    fixed_store: Option<u64>,
    end_unmodeled: Option<u64>,
    omitted: Option<u64>,
    compact_trap: Option<u64>,
    idle_tick: Option<u64>,
    reset: Option<u64>,
    reset_admission: Option<u64>,
    register_ex: Option<u64>,
    data_ex: Option<u64>,
    address_ex: Option<u64>,
    operand_fetch: Option<u64>,
    reset_ex_end: Option<u64>,
    staged_data: Option<u64>,
    repeat_r3: Option<u64>,
    repeat_d2_write: Option<u64>,
    repeat_of: Option<u64>,
    issue_slot: Option<u64>,
    isolated_result: Option<u64>,
    io_address: Option<u64>,
    program_pairs: Option<u64>,
    speculative_delay: Option<u64>,
    address_generation_end: Option<u64>,
    ff: Option<FfOps>,
    data: Option<DataOps>,
    cells: Option<CellOps>,
    selector: Option<selector::Ops>,
    status: Option<StatusOps>,
    entry_fft_request: Option<u64>,
}

pub(crate) fn seed_explicit_output(
    arch: &Architecture, fd: &mut Funcdata, pending: Option<&crate::fspec::PrototypePieces>,
) -> KunaResult<()> {
    if !arch.archid.starts_with("Carmel:") {
        return Ok(());
    }
    // Flow binds optional physical slots before normal ABI recovery seeds the prototype.
    if let Some(output) = pending.or_else(|| arch.symboltab.function_proto_pieces_across_scopes(fd.get_address()))
        .and_then(|pieces| pieces.output_storage.as_ref())
    {
        let proto = fd.get_func_proto_mut();
        proto.attach_internal_store(arch.types().get_type_void()?);
        proto.set_output(output);
    }
    Ok(())
}

impl<'a> PhaseDecode<'a> {
    pub(crate) fn enter(arch: &'a Architecture) -> Option<Self> {
        if !arch.archid.starts_with("Carmel:") {
            return None;
        }
        let index = |name: &[u8]| arch.userops.get_op_by_name(name).map(|op| op.get_index() as u64);
        let tick = index(b"carmel_record_admission")?;
        let admission = index(b"carmel_read_address_admission")?;
        let entry_admission = index(b"carmel_read_entry_admission");
        let redirect = index(b"carmel_known_redirect");
        let delay_tick = index(b"carmel_delay_slot_admission");
        let delay_mask = index(b"carmel_modeled_delay_mask");
        let fixed_read_tick = index(b"carmel_fixed_read_admission");
        let fixed_load = index(b"carmel_single_data_load");
        let fixed_store = index(b"carmel_single_data_store");
        let end_unmodeled = index(b"carmel_end_unmodeled_issue");
        let omitted = index(b"carmel_omitted_sequential_slot");
        let compact_trap = index(b"carmel_prove_compact_trap");
        let idle_tick = index(b"carmel_record_idle_admission");
        let reset = index(b"carmel_d2_reset");
        let reset_admission = index(b"carmel_sample_reset_admission");
        let register_ex = index(b"carmel_register_only_ex");
        let data_ex = index(b"carmel_data_only_ex");
        let address_ex = index(b"carmel_address_only_ex");
        let operand_fetch = index(b"carmel_operand_fetch_survives");
        let reset_ex_end = index(b"carmel_d2_end_ex_controls");
        let staged_data = index(b"carmel_staged_wb_data");
        let repeat_r3 = index(b"carmel_prove_repeat_r3_sample");
        let repeat_d2_write = index(b"carmel_repeat_d2_write");
        let repeat_of = index(b"carmel_repeat_register_at_of");
        let issue_slot = index(b"carmel_sample_issue_slot");
        let isolated_result = index(b"carmel_require_isolated_result");
        let io_address = index(b"carmel_publish_io_address");
        let program_pairs = index(b"carmel_sample_program_pairs");
        let speculative_delay = index(b"carmel_prove_speculative_delay");
        let address_generation_end = index(b"carmel_address_generation_end");
        let ff = (|| Some(FfOps {
            capture: index(b"carmel_capture_ff_before_ex")?,
            fetch: index(b"carmel_sample_ff_at_of")?,
            execute: index(b"carmel_sample_ff_at_ex")?,
            late_tick: index(b"carmel_record_ff_late_admission")?,
            visibility: index(b"carmel_record_ff_visibility")?,
        }))();
        let data = (|| Some(DataOps {
            reserve: index(b"carmel_of_reserve_word")?,
            commit: index(b"carmel_wb_data_commit")?,
            older: index(b"carmel_of_older_wb_word"),
            conflict: index(b"carmel_data_read_conflict"),
            delay: index(b"carmel_data_delay"),
            late_address: index(b"carmel_load_address_result"),
            indexed_address: index(b"carmel_indexed_address_ready"),
        }))();
        let cells = (|| Some(CellOps {
            read: index(b"carmel_read_issue_cell")?,
            write: index(b"carmel_write_issue_cell")?,
            write_inc: index(b"carmel_write_inc_issue_cell"),
            write_copy_va2: index(b"carmel_write_copy_va2_cell"),
            tick: index(b"carmel_record_cell_admission")?,
        }))();
        let selector = selector::Ops::resolve(index);
        let status = (|| Some(StatusOps {
            read: index(b"carmel_sample_ex_status")?,
            publish: index(b"carmel_publish_ex_status")?,
            restore: index(b"carmel_restore_est_after_next_ex")?,
            redirect: index(b"carmel_known_carry_redirect")?,
        }))();
        let entry_fft_request = index(b"carmel_sample_entry_fft_request");
        let (word, bits) = arch.with_context_db(|db| {
            let field = db.get_variable(b"carmel_phase_emit").ok()?;
            Some((field.get_word() as usize, field.get_mask() << field.get_shift()))
        })?;
        let translate = arch.translate();
        let saved = translate.set_context_read_override(word, 0, 0);
        translate.set_context_read_override(word, saved.0 | bits, saved.1 | bits);
        Some(Self { arch, translate, word, saved, tick, admission, entry_admission, redirect, delay_tick, delay_mask,
            fixed_read_tick, fixed_load, fixed_store, end_unmodeled, omitted, compact_trap, idle_tick, reset, register_ex, data_ex, address_ex,
            operand_fetch, reset_admission, reset_ex_end,
            staged_data, repeat_r3, repeat_d2_write, repeat_of, issue_slot, isolated_result,
            io_address, program_pairs, speculative_delay, address_generation_end, ff, data, cells,
            selector, status, entry_fft_request })
    }

    pub(crate) fn lower(&self, fd: &mut Funcdata, visits: &VisitedMap) -> KunaResult<()> {
        seed_modulo_alignment(fd, self.translate, self.arch)?;
        let mut markers = Vec::new();
        let mut delay_queries = Vec::new();
        let mut slot_clocks = BTreeMap::<u64, usize>::new();
        let mut dual_reads = BTreeSet::new();
        let mut ff_fetches = false;
        let mut ff_late_visibility = false;
        let mut reads = false;
        let mut entry_reads = false;
        let mut slot_fetches = false;
        let mut scheduled_data = false;
        let mut data_delays = BTreeMap::new();
        let mut late_addresses = Vec::new();
        let mut indexed_addresses = Vec::new();
        let mut issue_cells = false;
        let mut resets = Vec::new();
        let mut address_ex = Vec::new();
        let mut repeat_samples = Vec::new();
        let mut repeat_writes = Vec::new();
        let mut repeat_operand_fetches = Vec::new();
        let mut isolated_results = Vec::new();
        let mut io_publications = Vec::new();
        let mut program_transfers = Vec::new();
        let mut speculative_delays = Vec::new();
        let mut address_ends = Vec::new();
        let mut selectors = selector::Samples::default();
        let mut need_status = false;
        let mut est_restores = Vec::new();
        let mut entry_fft_requests = Vec::new();
        for (_, op_id) in fd.obank().iter_all() {
            let op = fd.obank().get(op_id).unwrap();
            if op.get_parent().is_none() { continue; }
            let Some(index) = userop(fd, op) else { continue };
            let offset = op.get_addr().get_offset();
            if index == self.tick || Some(index) == self.fixed_read_tick
                || self.cells.is_some_and(|cells| index == cells.tick) {
                markers.push((op_id, offset, Mark::Tick));
            } else if self.selector.is_some_and(|ops| ops.record(&mut selectors, index, op_id, offset)) {
                continue;
            } else if Some(index) == self.idle_tick {
                markers.push((op_id, offset, Mark::Idle));
            } else if Some(index) == self.reset {
                resets.push(op_id);
            } else if Some(index) == self.reset_admission {
                markers.push((op_id, offset, Mark::ResetAdmission));
            } else if Some(index) == self.register_ex {
                markers.push((op_id, offset, Mark::RegisterEx));
            } else if Some(index) == self.data_ex {
                markers.push((op_id, offset, Mark::DataEx));
            } else if Some(index) == self.address_ex {
                address_ex.push((op_id, offset));
            } else if Some(index) == self.operand_fetch {
                markers.push((op_id, offset, Mark::OperandFetch));
            } else if Some(index) == self.reset_ex_end {
                markers.push((op_id, offset, Mark::ResetExEnd));
            } else if Some(index) == self.staged_data {
                markers.push((op_id, offset, Mark::StagedData));
            } else if self.ff.is_some_and(|ff| index == ff.late_tick) {
                dual_reads.insert(offset);
                markers.push((op_id, offset, Mark::Tick));
            } else if self.ff.is_some_and(|ff| index == ff.visibility) {
                ff_late_visibility |= ff_is_late(fd, op);
                markers.push((op_id, offset, Mark::FfVisibility));
            } else if self.ff.is_some_and(|ff| index == ff.fetch) {
                ff_fetches = true;
            } else if self.ff.is_some_and(|ff| index == ff.capture || index == ff.execute) {
                markers.push((op_id, offset, Mark::Copy));
            } else if Some(index) == self.redirect || self.status.is_some_and(|status| index == status.redirect) {
                markers.push((op_id, offset, Mark::Redirect));
            } else if Some(index) == self.delay_tick {
                *slot_clocks.entry(offset).or_default() += 1;
                markers.push((op_id, offset, Mark::Slot));
            } else if self.data.is_some_and(|data| data.delay == Some(index)) {
                let bubbles = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
                debug_assert!(bubbles.is_constant() && bubbles.get_offset() <= 2);
                if bubbles.get_offset() != 0 {
                    data_delays.insert(offset, bubbles.get_offset() as u8);
                }
                scheduled_data = true;
                markers.push((op_id, offset, Mark::DataSchedule));
            } else if self.data.is_some_and(|data| data.late_address == Some(index)) {
                late_addresses.push(op_id);
            } else if self.data.is_some_and(|data| data.indexed_address == Some(index)) {
                indexed_addresses.push(op_id);
                markers.push((op_id, offset, Mark::DataSchedule));
            } else if Some(index) == self.end_unmodeled {
                markers.push((op_id, offset, Mark::EndUnmodeled));
            } else if Some(index) == self.omitted {
                markers.push((op_id, offset, Mark::Omitted));
            } else if Some(index) == self.compact_trap {
                markers.push((op_id, offset, Mark::CompactTrap));
            } else if Some(index) == self.fixed_load || Some(index) == self.fixed_store {
                markers.push((op_id, offset, Mark::FixedAccess));
            } else if Some(index) == self.delay_mask {
                delay_queries.push((op_id, offset));
            } else if Some(index) == self.repeat_r3 {
                repeat_samples.push(op_id);
            } else if Some(index) == self.repeat_d2_write {
                repeat_writes.push(op_id);
            } else if Some(index) == self.repeat_of {
                repeat_operand_fetches.push(op_id);
            } else if self.data.is_some_and(|data| data.older == Some(index)) {
                scheduled_data = true;
            } else if Some(index) == self.isolated_result {
                isolated_results.push(op_id);
            } else if Some(index) == self.io_address {
                io_publications.push(op_id);
            } else if Some(index) == self.program_pairs {
                program_transfers.push(op_id);
            } else if Some(index) == self.speculative_delay {
                speculative_delays.push(op_id);
            } else if Some(index) == self.address_generation_end {
                address_ends.push((offset, op_id));
            } else if self.status.is_some_and(|status| index == status.read) {
                need_status |= required_status(fd, op);
                markers.push((op_id, offset, Mark::StatusRead));
            } else if self.status.is_some_and(|status| index == status.publish) {
                markers.push((op_id, offset, Mark::StatusPublish));
            } else if self.status.is_some_and(|status| index == status.restore) {
                est_restores.push(op_id);
            } else if Some(index) == self.entry_fft_request {
                entry_fft_requests.push(op_id);
            } else if Some(index) == self.issue_slot {
                slot_fetches = true;
            } else if self.data.is_some_and(|data| index == data.reserve || index == data.commit) {
                scheduled_data = true;
                markers.push((op_id, offset, Mark::DataSchedule));
            } else if self.cells.is_some_and(|cells| cells.access(index).is_some()) {
                issue_cells = true;
            } else if index == self.admission {
                reads = true;
            } else if Some(index) == self.entry_admission {
                entry_reads = true;
            }
        }
        for request in entry_fft_requests {
            self.lower_entry_fft_request(fd, request)?;
        }
        reads |= entry_reads;
        let empty_entry = (!isolated_results.is_empty() || !est_restores.is_empty()
            || !io_publications.is_empty() || !speculative_delays.is_empty())
            && self.arch.with_context_db(|db| {
                matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", fd.get_address()), Ok(1))
            });
        let compact_sub_entry = if !isolated_results.is_empty() || !est_restores.is_empty() {
            let empty_wb = self.arch.with_context_db(|db| {
                matches!(db.get_variable_value(b"carmel_entry_wb_empty", fd.get_address()), Ok(1))
            });
            prove_isolated_results(self, fd, visits, &isolated_results, &markers, &address_ends,
                empty_entry, empty_wb, &est_restores, |at| {
                self.arch.with_context_db(|db| {
                    matches!(db.get_variable_value(b"carmel_issue", at), Ok(3))
                        && matches!(db.get_variable_value(b"carmel_addrupdate_bound", at), Ok(1))
                })
            })?
        } else {
            false
        };
        io_address::lower(fd, visits, &io_publications, &address_ends, &markers, empty_entry)?;
        if !program_transfers.is_empty() {
            program_transfer::lower(self, fd, &program_transfers, empty_entry)?;
        }
        if !speculative_delays.is_empty() {
            speculative_delay::lower(self, fd, visits, &speculative_delays, empty_entry)?;
        }
        if !repeat_samples.is_empty() {
            prove_repeat_samples(fd, visits, &repeat_samples, self.repeat_d2_write)?;
        }
        if !repeat_operand_fetches.is_empty() {
            bind_repeat_operands(fd, visits, &repeat_operand_fetches, self)?;
        }
        if let Some(ops) = self.selector {
            ops.lower(self, fd, visits, &markers, selectors)?;
        }
        for write in repeat_writes {
            lower_copy(fd, write, 1);
        }
        let omitted = markers.iter().find_map(|&(_, offset, kind)| (kind == Mark::Omitted).then_some(offset));
        let trap = markers.iter().find_map(|&(_, offset, kind)| (kind == Mark::CompactTrap).then_some(offset));
        if let Some(offset) = omitted {
            prove_omitted_prefix(fd, visits, &markers, offset, trap)?;
        } else if let Some(offset) = trap {
            return Err(KunaError::lowlevel(format!("Unproved Carmel compact TRAP prefix at CODE {:#x}", offset / 3)));
        }
        let reset_sites: BTreeSet<_> = resets.iter()
            .map(|&op| fd.obank().get(op).unwrap().get_addr().get_offset()).collect();
        let overlap = if resets.is_empty() {
            Overlap::default()
        } else {
            let mut effects = BTreeMap::<u64, IssueEffects>::new();
            for &(id, offset, kind) in &markers {
                match kind {
                    Mark::Idle => effects.entry(offset).or_default().idle = true,
                    Mark::RegisterEx => effects.entry(offset).or_default().execute = Some(Execute::Register(id)),
                    Mark::DataEx => effects.entry(offset).or_default().execute = Some(Execute::Data(id)),
                    Mark::OperandFetch => effects.entry(offset).or_default().operand_fetch = Some(id),
                    Mark::ResetExEnd => effects.entry(offset).or_default().reset_ex_end = Some(id),
                    Mark::ResetAdmission => effects.entry(offset).or_default().reset_admission = Some(id),
                    Mark::EndUnmodeled if reset_sites.contains(&offset) => {
                        effects.entry(offset).or_default().reset_exit = Some(id);
                    }
                    Mark::StagedData => effects.entry(offset).or_default().staged_data = Some(id),
                    _ => {}
                }
            }
            for &(id, offset) in &address_ex {
                effects.entry(offset).or_default().execute = Some(Execute::AddressOnly(id));
            }
            lower_control(fd, visits, &resets, &effects)?
        };
        entry_reads |= !overlap.early_admission.is_empty();
        reads |= entry_reads;
        for (mark, _) in address_ex {
            match overlap.admission.get(&mark) {
                None => lower_copy(fd, mark, 1),
                Some(AddressAdmission::Entry) => lower_copy(fd, mark, 2),
                Some(AddressAdmission::History) => {
                    let userop = fd.new_constant(4, self.admission);
                    let ce1 = fd.new_constant(1, 1);
                    fd.op_remove_input(mark, 2);
                    fd.op_set_input(mark, userop, 0)?;
                    fd.op_set_input(mark, ce1, 1)?;
                    reads = true;
                }
            }
        }
        let mut delayed = BTreeMap::new();
        for (query, offset) in delay_queries {
            let modeled = slot_clocks.get(&offset) == Some(&1);
            delayed.insert(offset, modeled);
            let mask = fd.new_constant(2, if modeled { 0xffff } else { 0 });
            fd.op_set_opcode(query, type_op_for(OpCode::CPUI_COPY));
            fd.op_set_input(query, mask, 0)?;
        }
        data_delays.retain(|offset, _| slot_clocks.get(offset) == Some(&2));
        if !reads && !ff_fetches && !ff_late_visibility && !slot_fetches
            && !scheduled_data && !issue_cells && dual_reads.is_empty() && !need_status
            && late_addresses.is_empty() {
            for (marker, _, kind) in markers {
                match kind {
                    Mark::Copy | Mark::StatusRead => lower_copy(fd, marker, 1),
                    Mark::OperandFetch => lower_operand_fetch(fd, marker, overlap.canceled.contains(&marker), None)?,
                    _ => fd.op_destroy(marker),
                }
            }
            return Ok(());
        }
        let mut known = BTreeMap::<u64, Boundary>::new();
        let mut cleanup = Vec::new();
        let mut copies = Vec::new();
        let mut pruned_fetch_edge = false;
        let late_idle = (!late_addresses.is_empty()).then(|| markers.iter().filter_map(|&(_, offset, kind)|
            (kind == Mark::Idle).then_some(offset)).collect());
        for (marker, offset, kind) in markers {
            let modeled = delayed.get(&offset).copied();
            if kind == Mark::DataSchedule
                && fd.bb_op_next(marker).is_some_and(|next| overlap.claimed_wb.contains(&next))
                && self.data.is_some_and(|data|
                    userop(fd, fd.obank().get(marker).unwrap()) == Some(data.commit))
            {
                // A proved RESET window already accounts for this write and overlapping OF.
                fd.op_destroy(marker);
                continue;
            }
            if matches!(kind, Mark::StatusRead | Mark::StatusPublish) {
                if need_status && modeled != Some(false) {
                    known.entry(offset).or_default().status = true;
                }
                if kind == Mark::StatusPublish {
                    cleanup.push(marker);
                } else if !need_status {
                    lower_copy(fd, marker, 1);
                }
                continue;
            }
            if kind == Mark::OperandFetch {
                let gate = overlap.qualified_fetch.get(&marker).copied();
                let canceled = overlap.canceled.contains(&marker);
                if gate.is_none() {
                    pruned_fetch_edge |= prune_direct_operand_fetch(fd, visits, marker, canceled)?;
                }
                lower_operand_fetch(fd, marker, canceled, gate)?;
            } else if kind == Mark::ResetAdmission {
                continue;
            } else if matches!(kind, Mark::RegisterEx | Mark::DataEx | Mark::ResetExEnd)
                || modeled == Some(false)
                || (kind == Mark::Slot && modeled.is_none() && !data_delays.contains_key(&offset)) {
                fd.op_destroy(marker);
            } else if kind == Mark::Copy {
                copies.push(marker);
            } else if matches!(kind, Mark::Redirect | Mark::DataSchedule | Mark::StagedData) {
                cleanup.push(marker);
            } else if kind == Mark::FfVisibility {
                known.entry(offset).or_default().ff = true;
                cleanup.push(marker);
            } else {
                known.entry(offset).or_default().address = true;
                if matches!(kind, Mark::EndUnmodeled | Mark::FixedAccess | Mark::Omitted | Mark::CompactTrap)
                    || (kind == Mark::Slot && data_delays.contains_key(&offset)) {
                    cleanup.push(marker);
                }
            }
        }
        if pruned_fetch_edge || overlap.stopped {
            fd.structure_reset();
            fd.remove_unreachable_blocks(false, true)?;
            cleanup.retain(|&op| fd.obank().get(op).is_some_and(|op| op.get_parent().is_some()));
            copies.retain(|&op| fd.obank().get(op).is_some_and(|op| op.get_parent().is_some()));
        }
        let late_placements = if let Some(idle) = late_idle.as_ref() {
            plan_late_addresses(fd, visits, &late_addresses, &indexed_addresses, idle, self)?
        } else {
            Vec::new()
        };
        // structure_reset has assigned dense block numbers in this order.
        let blocks: Vec<_> = (0..fd.bblocks_get_size()).map(|n| fd.bblocks_get_block(n)).collect();
        let ff_regs = if dual_reads.is_empty() && !ff_late_visibility {
            None
        } else {
            let reg_addr = |name: &[u8]| {
                let reg = self.translate.get_register_varnode(name)
                    .map_err(|_| KunaError::lowlevel("Carmel FF register storage is missing"))?;
                Ok::<_, KunaError>(Address::new(reg.space.unwrap(), reg.offset))
            };
            Some([reg_addr(b"FF1")?, reg_addr(b"FF2")?])
        };
        let traces: Vec<_> = blocks.iter().map(|&block| {
            let ports = ff_regs.as_ref().map_or(&[][..], |ports| &ports[..]);
            self.trace(fd, visits, &known, &delayed, &data_delays, &dual_reads, ports, scheduled_data,
                &reset_sites, &overlap.early_admission, need_status, block)
        }).collect();
        let entry_wb_empty = scheduled_data && self.arch.with_context_db(|db| {
            matches!(db.get_variable_value(b"carmel_entry_wb_empty", fd.get_address()), Ok(1))
        });
        let inputs = incoming_proofs(fd, visits, &blocks, &traces, issue_cells, entry_wb_empty);
        let mut observed_optional_cells: [BTreeMap<BlockId, bool>; 2] = Default::default();
        let mut data_window = if scheduled_data {
            self.plan_data_window(fd, visits, &blocks, &reset_sites, &traces, &data_delays, compact_sub_entry)?
        } else {
            DataWindow::default()
        };
        for (trace, mut proof) in traces.iter().zip(inputs.iter().copied()) {
            for &event in &trace.events {
                match event {
                    Event::ReadStatus(op, true) if !matches!(proof.status, STATUS_ENTRY | STATUS_PUBLISHED) => {
                        return Err(sample_error(fd, op, "execution status provenance"));
                    }
                    Event::Read(op, false, 0) if proof.age != CLOCKS => {
                        let addr = fd.obank().get(op).unwrap().get_addr();
                        return Err(KunaError::lowlevel(format!(
                            "Unproved Carmel address admission at CODE {:#x}: {} of {CLOCKS} clocks",
                            addr.get_offset() / 3, proof.age,
                        )));
                    }
                    Event::Read(op, true, ahead) if proof.age < CLOCKS - ahead
                        && !(proof.entry_ages.is_power_of_two()
                            && proof.entry_ages.trailing_zeros() as usize + ahead < CLOCKS) => {
                        return Err(sample_error(fd, op, "incoming address-admission history"));
                    }
                    Event::FfFetch(op) if !matches!(proof.ff, FF_LIVE | FF_OLDER) => {
                        return Err(sample_error(fd, op, "FF operand fetch"));
                    }
                    Event::RawFfRead(op) if proof.ff & FF_OLDER != 0 => {
                        return Err(sample_error(fd, op, "FF input stage after late write"));
                    }
                    Event::IssueSlot(op) if !proof.slot_offsets.is_power_of_two() => {
                        return Err(sample_error(fd, op, "issue slot"));
                    }
                    Event::OfWord(op) if proof.untyped_wb & OLDER_WB != 0
                        || data_window.reads.get(&op).copied().unwrap_or(0) != proof.typed_wb & OLDER_WB => {
                        return Err(sample_error(fd, op, "DATA operand fetch with older writeback"));
                    }
                    Event::OlderWb(op) if (proof.untyped_wb | proof.typed_wb) & WB_AGE_TWO == 0
                        && !data_window.queries.contains_key(&op)
                        && overlap.guarded_data.contains(&address_of(fd, op).get_offset())
                        && fd.obank().get(op).unwrap().num_input() == 1
                        && pcode_size(fd, fd.obank().get(op).unwrap().get_out(), 4) => {
                        // A RESET edge invalidates the linear DATA plan; accept
                        // the reservation only if this path has no age-two WB.
                        data_window.queries.insert(op, false);
                    }
                    Event::OlderWb(op) if proof.untyped_wb & WB_AGE_TWO != 0
                        || data_window.queries.get(&op).copied() != Some(proof.typed_wb & WB_AGE_TWO != 0) => {
                        return Err(sample_error(fd, op, "DATA age-two writeback reservation"));
                    }
                    Event::RawLoad(op) if proof.typed_wb & OLDER_WB != 0
                        && data_window.reads.get(&op).copied().unwrap_or(0) != proof.typed_wb & OLDER_WB => {
                        return Err(sample_error(fd, op, "DATA read with older writeback"));
                    }
                    Event::OpaqueTransfer(op) if proof.typed_wb != 0
                        && !data_window.terminals.contains(&op) => {
                        return Err(sample_error(fd, op, "DATA writeback before opaque control transfer"));
                    }
                    Event::Cell(write, cell, CellAccess::OptionalWrite(banks)) if proof.cell_bit(cell).is_none()
                        && banks.cells().contains(&cell)
                        && !self.observes_issue_cells(fd, write, banks.cells(),
                            &mut observed_optional_cells[banks as usize]) => {}
                    Event::Cell(op, cell, access) if proof.cell_bit(cell)
                        .is_none_or(|bit| access == CellAccess::Read && proof.cells & bit == 0) => {
                        return Err(sample_error(fd, op, "issue cell"));
                    }
                    _ => {}
                }
                proof = event.advance(proof);
            }
        }
        data_window.lower(fd)?;
        for (result, before) in late_placements {
            lower_copy(fd, result, 1);
            if let Some(before) = before {
                fd.op_uninsert(result);
                fd.op_insert_before(result, before);
            }
        }
        let slots = if reads {
            let scratch = self.translate.get_register_varnode(b"__CE_ADDRESS_HISTORY")
                .map_err(|_| KunaError::lowlevel("Carmel phase history storage is missing"))?;
            let space = scratch.space.as_ref().unwrap();
            Some(std::array::from_fn::<_, CLOCKS, _>(|i| Address::new(Rc::clone(space), scratch.offset + i as u64)))
        } else {
            None
        };
        let entry_history = if entry_reads {
            let vn = self.translate.get_register_varnode(b"CE_ADMISSION_BEFORE_0")
                .map_err(|_| KunaError::lowlevel("Carmel entry admission history storage is missing"))?;
            Some(Address::new(vn.space.unwrap(), vn.offset))
        } else {
            None
        };
        let entry_status = if need_status {
            let vn = self.translate.get_register_varnode(b"EST_LIVE_IN")
                .map_err(|_| KunaError::lowlevel("Carmel entry execution status storage is missing"))?;
            Some(Address::new(vn.space.unwrap(), vn.offset))
        } else {
            None
        };
        let cells_base = if issue_cells {
            let vn = self.translate.get_register_varnode(b"MAC1_MIDDLE_0")
                .map_err(|_| KunaError::lowlevel("Carmel issue cell storage is missing"))?;
            Some(Address::new(vn.space.unwrap(), vn.offset))
        } else {
            None
        };
        for (trace, mut proof) in traces.into_iter().zip(inputs) {
            for event in trace.events {
                match event {
                    Event::Tick(mark, ..) => {
                        if let Some(slots) = &slots {
                            for i in (1..CLOCKS).rev() {
                                let previous = fd.new_varnode(1, &slots[i - 1], None);
                                copy_before(fd, mark, previous, &slots[i])?;
                            }
                            lower_copy(fd, mark, 1);
                            fd.new_varnode_out(1, &slots[0], mark)?;
                        } else {
                            fd.op_destroy(mark);
                        }
                    }
                    Event::Read(read, allow_entry, ahead) => {
                        let address = if allow_entry && proof.age < CLOCKS - ahead {
                            entry_history.as_ref().unwrap() + (proof.entry_ages.trailing_zeros() as usize + ahead) as i64
                        } else {
                            slots.as_ref().unwrap()[CLOCKS - ahead - 1].clone()
                        };
                        let sample = fd.new_varnode(1, &address, None);
                        fd.op_set_opcode(read, type_op_for(OpCode::CPUI_INT_AND));
                        fd.op_set_input(read, sample, 0)?;
                    }
                    Event::ReadStatus(read, _) => {
                        if proof.status == STATUS_ENTRY {
                            let status = fd.new_varnode(2, entry_status.as_ref().unwrap(), None);
                            fd.op_set_input(read, status, 1)?;
                        }
                        lower_copy(fd, read, 1);
                    }
                    Event::FfFetch(read) => lower_copy(fd, read, if proof.ff == FF_OLDER { 2 } else { 1 }),
                    Event::IssueSlot(read) => {
                        let offset = proof.slot_offsets.trailing_zeros();
                        if offset == 0 {
                            lower_copy(fd, read, 1);
                        } else {
                            let offset = fd.new_constant(1, u64::from(offset));
                            fd.op_set_opcode(read, type_op_for(OpCode::CPUI_INT_ADD));
                            fd.op_set_input(read, offset, 0)?;
                        }
                    }
                    Event::Cell(id, cell, CellAccess::OptionalWrite(_)) if proof.cell_bit(cell).is_none() => {
                        fd.op_destroy(id);
                    }
                    Event::Cell(id, cell, access) => {
                        let slot = if GLOBAL_ISSUE_CELLS & (1 << cell) != 0 {
                            0
                        } else {
                            proof.slot_offsets.trailing_zeros()
                        };
                        // VAR1 storage begins at 0x800, skipping 0x7c0.
                        let bank = if cell == VAR1_CELL { 19 } else { cell };
                        let address = cells_base.as_ref().unwrap() + i64::from(bank * 64 + slot * 8);
                        if access == CellAccess::Read {
                            let source = fd.new_varnode(8, &address, None);
                            fd.op_set_input(id, source, 1)?;
                            lower_copy(fd, id, 1);
                        } else {
                            lower_copy(fd, id, 2);
                            fd.new_varnode_out(8, &address, id)?;
                        }
                    }
                    _ => {}
                }
                proof = event.advance(proof);
            }
        }
        for marker in copies {
            lower_copy(fd, marker, 1);
        }
        for marker in cleanup {
            fd.op_destroy(marker);
        }
        Ok(())
    }

    fn trace(
        &self, fd: &Funcdata, visits: &VisitedMap, known: &BTreeMap<u64, Boundary>, delayed: &BTreeMap<u64, bool>,
        data_delays: &BTreeMap<u64, u8>,
        dual_reads: &BTreeSet<u64>, ff_regs: &[Address], scheduled_data: bool, resets: &BTreeSet<u64>,
        early_reset: &BTreeMap<OpId, usize>, need_status: bool, block: BlockId,
    ) -> Trace {
        let mut trace = Trace::default();
        let mut fixed_bus = None;
        let mut data_access = None;
        let mut current = fd.bb_op_head(block);
        while let Some(id) = current {
            let op = fd.obank().get(id).unwrap();
            let addr = op.get_addr();
            if trace.last.as_ref() != Some(addr) {
                let boundary = known.get(&addr.get_offset()).copied().unwrap_or_default();
                let discontinuity = trace.last.as_ref().is_some_and(|previous| !contiguous(visits, previous, addr));
                // The function entry proof already describes the pipeline at
                // this address; a missing marker for an unmodeled first issue
                // must not replace it with the opaque-barrier window.
                let entry = trace.last.is_none() && addr == fd.get_address();
                if discontinuity {
                    trace.events.push(Event::Barrier(false));
                } else if !boundary.address && !entry {
                    // A contiguous issue without its own admission marker
                    // leaves the pipeline age unproved, but an issue that
                    // has not issued a DATA store cannot leave one in flight.
                    trace.events.push(Event::Boundary(boundary.ff));
                }
                // Status provenance survives an issue that provably leaves EST
                // untouched. A control discontinuity, or an EST write/status
                // publication without its own status marker, still drops it.
                let touches_est = self.translate.get_register_varnode(b"EST").ok().is_some_and(|est| {
                    let address = est.get_addr();
                    fd.obank().iter_all().any(|(_, id)| {
                        let op = fd.obank().get(id).unwrap();
                        if op.get_parent().is_none() || op.get_addr() != addr { return false; }
                        let marker = userop(fd, op);
                        if self.status.is_some_and(|status|
                            marker == Some(status.read) || marker == Some(status.publish))
                        {
                            return true;
                        }
                        op.get_out().and_then(|out| fd.vbank().get(out))
                            .is_some_and(|out| out.overlap_range(&address, est.size as i32) >= 0)
                    })
                });
                if need_status && (discontinuity || (!boundary.status && touches_est)) {
                    trace.events.push(Event::StatusUnknown);
                }
                trace.first.get_or_insert_with(|| addr.clone());
                trace.last = Some(addr.clone());
                trace.redirect_edges = 0;
                trace.data_refilled = false;
                fixed_bus = None;
                data_access = None;
            }
            let marker = userop(fd, op);
            if scheduled_data {
                match op.code() {
                    OpCode::CPUI_LOAD if data_access != Some(OpCode::CPUI_LOAD) => trace.events.push(Event::RawLoad(id)),
                    OpCode::CPUI_STORE if data_access != Some(OpCode::CPUI_STORE) => trace.events.push(Event::DataStore(false)),
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN =>
                        trace.events.push(Event::OpaqueTransfer(id)),
                    _ => {}
                }
                if data_access == Some(op.code()) {
                    data_access = None;
                }
            }
            match marker {
                Some(index) if Some(index) == self.delay_tick && data_delays.contains_key(&addr.get_offset()) => {
                    trace.events.push(Event::DataAdvance(1));
                }
                Some(index) if self.data.is_some_and(|data| data.delay == Some(index)) => {
                    if let Some(&bubbles) = data_delays.get(&addr.get_offset()) {
                        if pcode_constant(fd, op.get_in(1), u64::from(bubbles)) {
                            trace.events.push(Event::DataAdvance(bubbles));
                            trace.data_refilled = true;
                        }
                    }
                }
                Some(index) if index == self.tick || Some(index) == self.delay_tick
                    || Some(index) == self.idle_tick || self.cells.is_some_and(|cells| index == cells.tick) => {
                    let known_cells = if Some(index) == self.idle_tick {
                        u32::MAX
                    } else if self.cells.is_some_and(|cells| index == cells.tick) {
                        let mask = fd.vbank().get(op.get_in(2).unwrap()).unwrap();
                        debug_assert!(mask.is_constant() && matches!(mask.get_size(), 2 | 4));
                        mask.get_offset() as u32
                    } else {
                        0
                    };
                    trace.events.push(Event::Tick(id, false, known_cells));
                }
                Some(index) if Some(index) == self.fixed_read_tick => {
                    trace.events.push(Event::Tick(id, false, 0));
                    fixed_bus = Some(OpCode::CPUI_LOAD);
                }
                Some(index) if Some(index) == self.fixed_load => {
                    fixed_bus = Some(OpCode::CPUI_LOAD);
                }
                Some(index) if Some(index) == self.fixed_store => {
                    fixed_bus = Some(OpCode::CPUI_STORE);
                }
                Some(index) if self.ff.is_some_and(|ff| index == ff.late_tick) => {
                    trace.events.push(Event::Tick(id, true, 0));
                }
                Some(index) if self.ff.is_some_and(|ff| index == ff.visibility) => {
                    trace.events.push(Event::FfVisibility(ff_is_late(fd, op)));
                }
                Some(index) if self.ff.is_some_and(|ff| index == ff.fetch) => trace.events.push(Event::FfFetch(id)),
                Some(index) if index == self.admission || Some(index) == self.entry_admission => {
                    trace.events.push(Event::Read(id, index != self.admission, 0));
                }
                Some(index) if Some(index) == self.reset_admission => {
                    trace.events.push(Event::Read(id, true, early_reset[&id]));
                }
                Some(index) if need_status && self.status.is_some_and(|status| index == status.read) => {
                    trace.events.push(Event::ReadStatus(id, required_status(fd, op)));
                }
                Some(index) if need_status && self.status.is_some_and(|status| index == status.publish) => {
                    trace.events.push(Event::StatusPublish);
                }
                Some(index) if Some(index) == self.issue_slot => trace.events.push(Event::IssueSlot(id)),
                Some(index) if self.cells.is_some_and(|cells| cells.access(index).is_some()) => {
                    let cell = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
                    debug_assert!(cell.is_constant() && cell.get_size() == 1);
                    let access = self.cells.unwrap().access(index).unwrap();
                    trace.events.push(Event::Cell(id, cell.get_offset() as u32, access));
                }
                Some(index) if self.data.is_some_and(|data| index == data.reserve) => {
                    trace.events.push(Event::OfWord(id));
                    fixed_bus = Some(OpCode::CPUI_LOAD);
                    data_access = fixed_bus;
                }
                Some(index) if self.data.is_some_and(|data| data.older == Some(index)) => {
                    trace.events.push(Event::OlderWb(id));
                }
                Some(index) if self.data.is_some_and(|data| index == data.commit) => {
                    trace.events.push(Event::DataStore(true));
                    fixed_bus = Some(OpCode::CPUI_STORE);
                    data_access = fixed_bus;
                }
                Some(index) if Some(index) == self.end_unmodeled => {
                    trace.events.push(if resets.contains(&addr.get_offset()) {
                        Event::ResetData
                    } else {
                        Event::Barrier(false)
                    });
                    if need_status { trace.events.push(Event::StatusUnknown); }
                }
                Some(index) if Some(index) == self.redirect => {
                    trace.redirect_edges = if delayed.contains_key(&addr.get_offset()) { 2 } else { 1 };
                }
                Some(index) if self.status.is_some_and(|status| index == status.redirect) => {
                    trace.redirect_edges = 2;
                }
                _ if fixed_bus == Some(op.code()) => fixed_bus = None,
                _ if op.code() == OpCode::CPUI_LOAD && dual_reads.contains(&addr.get_offset()) => {}
                _ if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN
                    | OpCode::CPUI_LOAD | OpCode::CPUI_STORE) => {
                    // Bus effects and opaque transfers can change the spacing
                    // of the next sample. Prove its age again after this op.
                    trace.events.push(Event::Barrier(false));
                    if need_status { trace.events.push(Event::StatusUnknown); }
                    fixed_bus = None;
                }
                _ => {}
            }
            let typed_ff = self.ff.zip(marker)
                .is_some_and(|(ff, index)| index == ff.capture || index == ff.fetch || index == ff.execute);
            if !typed_ff && op_reads_ff(fd, op, ff_regs) {
                trace.events.push(Event::RawFfRead(id));
            }
            current = fd.bb_op_next(id);
        }
        trace
    }
}

impl PhaseDecode<'_> {
    fn lower_entry_fft_request(&self, fd: &mut Funcdata, id: OpId) -> KunaResult<()> {
        let op = fd.obank().get(id).unwrap();
        let block = op.get_parent().unwrap();
        // UPDATE_SR1 samples at OF, before a neighboring producer can set
        // the request in EX. Until that overlap is bound, only the actual
        // procedure ingress is representable.
        if op.get_addr() != fd.get_address() || fd.bblocks_ref().block(block).size_in() != 0
            || op.num_input() != 1 || !pcode_size(fd, op.get_out(), 1)
        {
            return Err(sample_error(fd, id, "entry FFT request"));
        }
        let request = self.translate.get_register_varnode(b"FFT_REQUEST_IN")
            .map_err(|_| KunaError::lowlevel("Carmel FFT request ingress storage is missing"))?;
        let addr = Address::new(request.space.unwrap(), request.offset);
        let input = fd.new_varnode(1, &addr, None);
        fd.op_set_input(id, input, 0)?;
        fd.op_set_opcode(id, type_op_for(OpCode::CPUI_COPY));
        Ok(())
    }
}

impl PhaseDecode<'_> {
    /// Only tagged producers may omit writes to unbound physical cells, and
    /// only when neither the returned value nor an operation the write can
    /// reach observes them. `successors` caches the per-block reachable scan.
    fn observes_issue_cells(
        &self, fd: &Funcdata, write: OpId, cells: &[u32], successors: &mut BTreeMap<BlockId, bool>,
    ) -> bool {
        let Ok(base) = self.translate.get_register_varnode(b"MAC1_MIDDLE_0") else { return true };
        let Some(space) = base.space else { return true };
        let overlaps = |addr: &Address, size: i32| {
            size > 0 && addr.get_space().is_some_and(|s| s.get_index() == space.get_index())
                && cells.iter().copied().any(|cell| {
                    let start = base.offset + u64::from(cell) * 64;
                    addr.get_offset() < start + 64 && start < addr.get_offset().saturating_add(size as u64)
                })
        };
        let proto = fd.get_func_proto();
        if proto.has_store() {
            let output = proto.get_output();
            if overlaps(&output.get_address(), output.get_size()) {
                return true;
            }
        }
        let read = self.cells.unwrap().read;
        let observes = |id: OpId| {
            let op = fd.obank().get(id).unwrap();
            matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
                || (userop(fd, op) == Some(read) && op.get_in(1).and_then(|id| fd.vbank().get(id))
                    .is_none_or(|word| !word.is_constant() || cells.contains(&(word.get_offset() as u32))))
                || (0..op.num_input()).any(|i| op.get_in(i).and_then(|id| fd.vbank().get(id))
                    .is_some_and(|vn| overlaps(vn.get_addr(), vn.get_size())))
        };
        let mut current = fd.bb_op_next(write);
        while let Some(id) = current {
            if observes(id) { return true; }
            current = fd.bb_op_next(id);
        }
        // An operation that executes only before the write cannot observe it.
        let block = fd.obank().get(write).unwrap().get_parent().unwrap();
        *successors.entry(block).or_insert_with(|| {
            let graph = fd.bblocks_ref();
            let edges = graph.block(block);
            let mut pending: Vec<_> = (0..edges.size_out()).map(|edge| edges.get_out(edge)).collect();
            let mut seen = BTreeSet::new();
            while let Some(next) = pending.pop() {
                if !seen.insert(next) { continue; }
                let mut current = fd.bb_op_head(next);
                while let Some(id) = current {
                    if observes(id) { return true; }
                    current = fd.bb_op_next(id);
                }
                let edges = graph.block(next);
                pending.extend((0..edges.size_out()).map(|edge| edges.get_out(edge)));
            }
            false
        })
    }
}

impl Drop for PhaseDecode<'_> {
    fn drop(&mut self) {
        self.translate.set_context_read_override(self.word, self.saved.0, self.saved.1);
    }
}

fn userop(fd: &Funcdata, op: &PcodeOp) -> Option<u64> {
    if op.code() != OpCode::CPUI_CALLOTHER { return None }
    let index = fd.vbank().get(op.get_in(0)?)?;
    index.is_constant().then(|| index.get_offset())
}

fn ff_is_late(fd: &Funcdata, op: &PcodeOp) -> bool {
    let mode = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
    debug_assert!(mode.is_constant() && mode.get_offset() <= 1);
    mode.get_offset() == 1
}

fn op_reads_ff(fd: &Funcdata, op: &PcodeOp, ff: &[Address]) -> bool {
    !ff.is_empty() && (0..op.num_input()).any(|i| op.get_in(i)
        .and_then(|id| fd.vbank().get(id))
        .is_some_and(|vn| ff.iter().any(|addr| vn.overlap_range(addr, 2) >= 0)))
}

fn required_status(fd: &Funcdata, op: &PcodeOp) -> bool {
    let required = fd.vbank().get(op.get_in(2).unwrap()).unwrap();
    debug_assert!(required.is_constant() && required.get_offset() <= 1);
    required.get_offset() != 0
}

fn lower_copy(fd: &mut Funcdata, op: OpId, input: i32) {
    let n = fd.obank().get(op).unwrap().num_input();
    for i in (0..n).rev() {
        if i != input {
            fd.op_remove_input(op, i);
        }
    }
    fd.op_set_opcode(op, type_op_for(OpCode::CPUI_COPY));
}

/// Resolve the explicit RESET gate before reasoning about DATA clock dominance.
fn prune_direct_operand_fetch(
    fd: &mut Funcdata, visits: &VisitedMap, marker: OpId, canceled: bool,
) -> KunaResult<bool> {
    let op = fd.obank().get(marker).unwrap();
    let block = op.get_parent().unwrap();
    // In P2 the read and write of a temporary still have distinct varnodes.
    let same_guard = |out: Option<VarnodeId>, input: Option<VarnodeId>| {
        out.and_then(|v| fd.vbank().get(v)).zip(input.and_then(|v| fd.vbank().get(v)))
            .is_some_and(|(out, input)| out.get_size() == 1 && input.get_size() == 1
                && out.get_space().get_name() == "unique" && out.get_addr() == input.get_addr())
    };
    let Some(next) = fd.bb_op_next(marker) else { return Ok(false); };
    let test = fd.obank().get(next).unwrap();
    let (branch, guard, inverted) = match test.code() {
        OpCode::CPUI_BOOL_NEGATE if same_guard(op.get_out(), test.get_in(0)) =>
            (fd.bb_op_next(next), test.get_out(), true),
        OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL
            if same_guard(op.get_out(), test.get_in(0)) && pcode_constant(fd, test.get_in(1), 0) =>
            (fd.bb_op_next(next), test.get_out(), test.code() == OpCode::CPUI_INT_EQUAL),
        _ => (Some(next), op.get_out(), false),
    };
    let Some(branch) = branch.filter(|&id| Some(id) == fd.bb_op_tail(block))
        .and_then(|id| fd.obank().get(id)) else { return Ok(false); };
    if branch.code() != OpCode::CPUI_CBRANCH || !same_guard(guard, branch.get_in(1)) {
        return Ok(false);
    }
    let edges = fd.bblocks_ref().block(block);
    let root = op.get_addr();
    if edges.size_out() != 2 || !(0..2).any(|edge| {
        fd.bb_op_head(edges.get_out(edge)).is_some_and(|head| address_of(fd, head) == root)
    }) || (0..2).any(|edge| {
        fd.bb_op_head(edges.get_out(edge)).is_none_or(|head| !contiguous(visits, root, address_of(fd, head)))
    }) {
        return Err(sample_error(fd, marker, "intra-issue DATA fetch guard"));
    }
    let dead = if !canceled ^ inverted ^ branch.is_boolean_flip() { 0 } else { 1 };
    fd.branch_remove_internal(block, dead)?;
    Ok(true)
}

fn lower_operand_fetch(fd: &mut Funcdata, op: OpId, canceled: bool, gate: Option<OpId>) -> KunaResult<()> {
    if let Some(gate) = gate {
        if !pcode_constant(fd, fd.obank().get(op).unwrap().get_in(1), 1) {
            return Err(sample_error(fd, op, "RESET operand fetch guard"));
        }
        let output = fd.obank().get(gate).unwrap().get_out().unwrap();
        let address = fd.vbank().get(output).unwrap().get_addr().clone();
        let admission = fd.new_varnode(1, &address, None);
        let veto = fd.new_constant(1, 0);
        fd.op_set_opcode(op, type_op_for(OpCode::CPUI_INT_EQUAL));
        fd.op_set_input(op, admission, 0)?;
        fd.op_set_input(op, veto, 1)?;
        return Ok(());
    }
    if canceled {
        let veto = fd.new_constant(1, 0);
        fd.op_set_input(op, veto, 1)?;
    }
    lower_copy(fd, op, 1);
    Ok(())
}

fn sample_error(fd: &Funcdata, op: OpId, sample: &str) -> KunaError {
    sample_error_at(address_of(fd, op), sample)
}

fn sample_error_at(addr: &Address, sample: &str) -> KunaError {
    KunaError::lowlevel(format!("Unproved Carmel {sample} at CODE {:#x}", addr.get_offset() / 3))
}

/// Serial p-code preserves the result only if no issued neighbor can sample or
/// contend with it before publication. Internal p-code branches are not issues.
fn prove_isolated_results(
    phase: &PhaseDecode<'_>,
    fd: &mut Funcdata, visits: &VisitedMap, windows: &[OpId],
    markers: &[(OpId, u64, Mark)], address_ends: &[(u64, OpId)], empty_entry: bool, empty_wb: bool,
    est_restores: &[OpId], address_only: impl Fn(&Address) -> bool,
) -> KunaResult<bool> {
    let (incoming, outgoing) = issue_edges(fd);
    let idle: BTreeSet<_> = markers.iter().filter_map(|&(_, offset, mark)|
        (mark == Mark::Idle).then_some(offset)).collect();
    // A setup issue that reaches no result marker (or only the CE clock and
    // feedback bookkeeping) cannot contend with the isolated result. The
    // isolated-result proof now reaches such predecessors; accept them
    // alongside explicit idle issues, but never an issue that carries a
    // result-producing marker.
    let address_bank: BTreeSet<u64> = ["R", "RN", "RM", "RL"].into_iter().flat_map(|prefix| {
        (0..8).filter_map(move |i| {
            phase.translate.get_register_varnode(format!("{prefix}{i}").as_bytes()).ok()
                .and_then(|reg| reg.space.map(|space| (space.get_index(), reg.offset)))
        })
    }).map(|(_, offset)| offset).collect();
    // A predecessor that reaches no result/status/DATA/CE marker and whose
    // p-code writes only address-bank registers from literals or AGU updates
    // cannot contend with the isolated result. Classify it by its effects.
    let quiet = |offset: u64| {
        if markers.iter().any(|&(_, at, mark)| at == offset && !matches!(mark, Mark::Tick | Mark::StatusRead | Mark::StatusPublish)) {
            return false;
        }
        fd.obank().iter_all().filter_map(|(_, id)| {
            let op = fd.obank().get(id).unwrap();
            (op.get_parent().is_some() && op.get_addr().get_offset() == offset).then_some(op)
        }).all(|op| {
            match op.code() {
                OpCode::CPUI_STORE | OpCode::CPUI_LOAD | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND
                | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_RETURN | OpCode::CPUI_CALLOTHER => return false,
                _ => {}
            }
            op.get_out().and_then(|out| fd.vbank().get(out)).is_none_or(|out| {
                let space = out.get_space();
                space.get_name() == "unique"
                    || (space.get_name() == "register" && address_bank.contains(&out.get_offset()))
            })
        })
    };
    let previous = |at: &Address| {
        let prior = incoming.get(&at.get_offset()).copied().flatten()?;
        (outgoing.get(&prior.get_offset()) == Some(&Some(at))
            && contiguous(visits, prior, at)
            && (idle.contains(&prior.get_offset()) || quiet(prior.get_offset()))).then_some(prior)
    };
    let next_issue = |at: &Address| {
        let next = outgoing.get(&at.get_offset()).copied().flatten()?;
        (incoming.get(&next.get_offset()) == Some(&Some(at))
            && contiguous(visits, at, next)).then_some(next.clone())
    };
    // A younger issue is neutral when it performs no address-admission CE
    // gate, no DATA access, and writes none of the registers LOADCE.NOT
    // publishes. CE-gated results and unconditional register moves are
    // neutral; CE-gated AGU/DATA effects still keep the window closed.
    let result_regs: Vec<(Address, i32)> = [&b"CECFG1"[..], b"CECFG2", b"CETBL"].into_iter()
        .filter_map(|name| phase.translate.get_register_varnode(name).ok())
        .map(|reg| (reg.get_addr(), reg.size as i32)).collect();
    let est = phase.translate.get_register_varnode(b"EST").ok();
    let younger_neutral = |offset: u64| {
        let ops: Vec<_> = fd.obank().iter_all().filter_map(|(_, id)| {
            let op = fd.obank().get(id).unwrap();
            (op.get_parent().is_some() && op.get_addr().get_offset() == offset).then_some(op)
        }).collect();
        // An unimplemented issue is unknown, not empty.
        if ops.is_empty() { return false; }
        let dump = |_op: &PcodeOp| {};





        let ce_gated = ops.iter().any(|op| {
            let marker = userop(fd, op);
            Some(phase.admission) == marker || phase.entry_admission == marker
        });
        // A write to an address-bank register is an AGU update only when the
        // same issue reads that register; a plain computed result into R/RN
        // is a CE-gated result and stays neutral.
        for &written in &address_bank {
            let reads = |op: &PcodeOp| (0..op.num_input()).any(|i|
                op.get_in(i).and_then(|v| fd.vbank().get(v)).is_some_and(|v|
                    v.get_space().get_name() == "register" && v.get_offset() == written));
            let writes = |op: &PcodeOp| op.get_out().and_then(|v| fd.vbank().get(v))
                .is_some_and(|v| v.get_space().get_name() == "register" && v.get_offset() == written);
            if ce_gated && ops.iter().copied().any(writes) && ops.iter().copied().any(reads) { return false; }
        }
        // An EST write is neutral when it merges feedback into the value it
        // reads: the write's input must be EST itself or a temporary whose
        // defining op in this issue reads EST. A direct overwrite is unknown.
        let reads_est = |op: &PcodeOp| est.as_ref().is_some_and(|est|
            (0..op.num_input()).any(|i| op.get_in(i).and_then(|v| fd.vbank().get(v))
                .is_some_and(|v| v.get_space().get_name() == "register" && v.get_offset() == est.offset)));
        if let Some(est) = est.as_ref() {
            for op in &ops {
                let writes_est = op.get_out().and_then(|v| fd.vbank().get(v))
                    .is_some_and(|v| v.get_space().get_name() == "register" && v.get_offset() == est.offset);
                if !writes_est || reads_est(op) || ops.iter().copied().any(reads_est) { continue; }
                let mut frontier: Vec<u64> = (0..op.num_input())
                    .filter_map(|i| op.get_in(i).and_then(|v| fd.vbank().get(v)))
                    .filter(|input| input.get_space().get_name() == "unique")
                    .map(|input| input.get_offset()).collect();
                let mut merged = false;
                for _ in 0..4 {
                    let mut next = Vec::new();
                    for def in fd.obank().iter_all().map(|(_, id)| fd.obank().get(id).unwrap()) {
                        let Some(def_out) = def.get_out().and_then(|v| fd.vbank().get(v)) else { continue; };
                        if def_out.get_space().get_name() != "unique"
                            || !frontier.contains(&def_out.get_offset()) { continue; }
                        if reads_est(def) { merged = true; break; }
                        next.extend((0..def.num_input())
                            .filter_map(|i| def.get_in(i).and_then(|v| fd.vbank().get(v)))
                            .filter(|v| v.get_space().get_name() == "unique")
                            .map(|v| v.get_offset()));
                    }
                    if merged || next.is_empty() { break; }
                    frontier = next;
                }
                if !merged { dump(op); return false; }
            }
        }
        // A branch whose destination is a constant or this issue's own start
        // is an internal CE veto, not a control transfer out of the issue.
        let internal_branch = |op: &PcodeOp| {
            op.get_in(0).and_then(|v| fd.vbank().get(v)).is_none_or(|dest|
                dest.is_constant() || (dest.get_space().get_name() == "code"
                    && dest.get_offset() == offset))
        };
        ops.iter().all(|op| {
            match op.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if !ce_gated => {}
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND
                | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => { dump(op); return false; }
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH if !internal_branch(op) => { dump(op); return false; }
                _ => {}
            }
            let marker = userop(fd, op);
            if op.code() == OpCode::CPUI_CALLOTHER {
                let known = marker.is_some_and(|m|
                    Some(m) == phase.entry_admission || Some(m) == phase.idle_tick
                        || m == phase.tick || Some(m) == phase.reset_admission
                        || Some(m) == phase.reset_ex_end
                        || phase.status.is_some_and(|status| m == status.read || m == status.publish));
                if !known { dump(op); return false; }
            }
            if marker == Some(phase.admission)
                || phase.data.is_some_and(|data| marker == Some(data.reserve)
                    || marker == Some(data.commit) || data.older == marker
                    || data.conflict == marker || data.delay == marker
                    || data.late_address == marker || data.indexed_address == marker)
            {
                dump(op);
                return false;
            }
            match op.get_out().and_then(|out| fd.vbank().get(out)) {
                None => true,
                Some(out) => {
                    if result_regs.iter().any(|(address, size)| out.overlap_range(address, *size) >= 0) {
                        dump(op);
                        return false;
                    }
                    true
                }
            }
        })
    };
    let following = |at: &Address, allow_agu: bool| {
        let next = next_issue(at).or_else(|| {
            // The issue graph can stop at an unmodelled fetch that still
            // retires in order; use the contiguous fetch order there.
            let size = visits.get(at).map_or(6, |visit| visit.size);
            Some(at + i64::from(size))
        });
        next.filter(|next| idle.contains(&next.get_offset()) || quiet(next.get_offset())
            || younger_neutral(next.get_offset())
            || (allow_agu && address_only(next)))
    };
    // Native traces: after an unconditional function RETURN with no
    // fall-through, the next consumer is the caller's issue and sees the
    // published result; the younger window is closed. Conditional returns,
    // calls, redirects and opaque transfers keep it open.
    let terminal_return = |at: &Address| {
        let mut returns = false;
        let mut conditional = false;
        for (_, id) in fd.obank().iter_all() {
            let op = fd.obank().get(id).unwrap();
            if op.get_parent().is_none() || op.get_addr().get_offset() != at.get_offset() { continue; }
            match op.code() {
                OpCode::CPUI_RETURN if op.get_halt_type() != 0 => conditional = true,
                OpCode::CPUI_RETURN => returns = true,
                OpCode::CPUI_CBRANCH if op.get_in(0).and_then(|v| fd.vbank().get(v))
                    .is_none_or(|dest| !dest.is_constant()
                        && !(dest.get_space().get_name() == "code"
                            && dest.get_offset() == at.get_offset())) => conditional = true,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND => conditional = true,
                _ => {}
            }
        }
        returns && !conditional && next_issue(at).is_none()
    };
    let mut compact_sub_entry = false;
    for &marker in windows {
        let op = fd.obank().get(marker).unwrap();
        let bound = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
        if !bound.is_constant() || !matches!(bound.get_offset(), 3 | 5 | 0x13 | 0x20 | 0x23 | 0x30 | 0x33 | 0x43 | 0x53) {
            return Err(sample_error(fd, marker, "isolated result bound"));
        }
        let root = op.get_addr();
        let mut at = root.clone();
        let tracked = |at: &Address, name: &[u8]| {
            let reg = phase.translate.get_register_varnode(name).ok()?;
            let space = reg.space?;
            phase.arch.with_context_db(|db| db.get_tracked_set(at).iter().find(|v| {
                v.loc.offset == reg.offset && v.loc.size == reg.size
                    && v.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())
            }).map(|v| v.val))
        };
        if bound.get_offset() == 0x30 {
            if !empty_entry || !empty_wb || root != fd.get_address()
                || incoming.contains_key(&root.get_offset())
                || tracked(root, b"PSTATUS").is_none_or(|v| v & 8 != 0)
            {
                return Err(sample_error(fd, marker, "cold control entry window"));
            }
            let count = op.get_in(2).and_then(|id| fd.vbank().get(id))
                .filter(|vn| vn.is_constant()).map(|vn| vn.get_offset()).unwrap_or(0);
            // The first low-half write is 7fff. Four more visits must
            // reach RA, and neither descriptor range nor published
            // stores may alias in the admitted linear window.
            let publishes = tracked(root, b"R2").filter(|&v| v >= 0x8000).map(|v| v - 0x7ffe);
            let bounded = publishes.is_some_and(|words| count >= words + 4
                && tracked(root, b"R5").is_some_and(|v| v >= 0x4000 && v.is_multiple_of(2)
                    && v + 2 * (words + 4) <= 0x7ffe));
            if !bounded || tracked(root, b"PACFG").is_none_or(|v| v & 0x0c30 != 0)
                || tracked(root, b"PSTATUS") != Some(0x10)
                || tracked(root, b"ECFG") != Some(0) || tracked(root, b"EST") != Some(0)
                || tracked(root, b"RN5") != Some(2)
                || tracked(root, b"CECFG1") != Some(0x1000) || tracked(root, b"CECFG2") != Some(0x1000)
                || !matches!(tracked(root, b"CETBL"), Some(0 | 0xffff))
            {
                return Err(sample_error(fd, marker, "repeat DATA conflict window"));
            }
            continue;
        }
        if bound.get_offset() == 0x20 {
            if !empty_entry || !empty_wb || root != fd.get_address()
                || incoming.contains_key(&root.get_offset())
                || tracked(root, b"PSTATUS").is_none_or(|v| v & 8 != 0)
            {
                return Err(sample_error(fd, marker, "cold control entry window"));
            }
            if tracked(root, b"PACFG").is_none_or(|v| v & 0x3003 != 0)
            {
                return Err(sample_error(fd, marker, "OR/BREAK address mode"));
            }
        }
        if matches!(bound.get_offset(), 0x33 | 0x43 | 0x53) {
            // Framing verified the peer and its idle successors. Require
            // the setup at an empty entry, not on a reachable incoming edge.
            let entry = fd.get_address();
            let entry_peer = bound.get_offset() == 0x43;
            let reached_from_setup = incoming.get(&root.get_offset()) == Some(&Some(entry))
                && outgoing.get(&entry.get_offset()) == Some(&Some(root))
                && contiguous(visits, entry, root);
            if !empty_entry || incoming.contains_key(&entry.get_offset())
                || (bound.get_offset() != 0x33
                    && (!empty_wb || tracked(entry, b"PSTATUS").is_none_or(|v| v & 0xf != 0)))
                || (entry_peer && root != entry) || (!entry_peer && !reached_from_setup)
            {
                return Err(sample_error(fd, marker, "repeat peer entry window"));
            }
            continue;
        }
        // These routes sample at a drained entry, before any older WB or
        // disconnected ALU input writer can intervene.
        let data_store = bound.get_offset() == 0x13;
        let register_result = bound.get_offset() == 0x23;
        if data_store || register_result {
            if !empty_entry || !empty_wb || &at != fd.get_address()
                || incoming.contains_key(&at.get_offset()) || (data_store && compact_sub_entry) {
                return Err(sample_error(fd, marker, "compact SUB entry window"));
            }
            compact_sub_entry |= data_store;
        }
        // Four older physical issues cover address generation through writeback.
        for _ in 0..4 {
            if &at == fd.get_address() && !incoming.contains_key(&at.get_offset()) {
                break;
            }
            at = previous(&at).ok_or_else(|| sample_error(fd, marker, "older result window"))?.clone();
        }
        at = root.clone();
        if let Some(arg) = op.get_in(2) {
            let next = next_issue(&at).ok_or_else(|| sample_error(fd, marker, "adjacent compact slot"))?;
            let offset = next.get_offset();
            let kind = fd.vbank().get(arg).unwrap();
            let proved = kind.is_constant() && match kind.get_offset() {
                1 => address_ends.iter().any(|&(site, _)| site == offset),
                2 => markers.iter().any(|&(_, site, mark)| site == offset && mark == Mark::Omitted),
                _ => false,
            };
            if !proved {
                return Err(sample_error(fd, marker, "adjacent compact slot"));
            }
            at = next;
        }
        for age in 0..(bound.get_offset() & 0xf) {
            if terminal_return(&at) { break; }
            let size = visits.get(&at).map_or(6, |visit| visit.size);
            if terminal_return(&(&at + i64::from(size))) { break; }
            // One bound sequential address-only peer can update pointers
            // without touching the captured DATA address or ALU1 operands.
            let Some(next) = following(&at, (data_store || register_result) && age == 0) else {
                let size = visits.get(&at).map_or(6, |visit| visit.size);
                if terminal_return(&(&at + i64::from(size))) { break; }
                return Err(sample_error(fd, marker, "younger result window"));
            };
            at = next;
            if register_result && age == 0 && !address_only(&at) {
                return Err(sample_error(fd, marker, "compact SUB younger AGU"));
            }
        }
    }
    let mut destinations = Vec::new();
    for &restore in est_restores {
        let root = address_of(fd, restore);
        if !windows.iter().any(|&mark| address_of(fd, mark) == root) {
            return Err(sample_error(fd, restore, "BANKXCHG isolation"));
        }
        let next = following(root, false).ok_or_else(|| sample_error(fd, restore, "BANKXCHG status publication"))?;
        let publish = markers.iter().find_map(|&(id, offset, mark)|
            (offset == next.get_offset() && mark == Mark::StatusPublish).then_some(id))
            .ok_or_else(|| sample_error(fd, restore, "BANKXCHG successor status publication"))?;
        let after = fd.bb_op_next(publish)
            .ok_or_else(|| sample_error(fd, restore, "BANKXCHG successor status boundary"))?;
        destinations.push((restore, after));
    }
    for (restore, after) in destinations {
        lower_pending_word(fd, restore, after)?;
    }
    for &marker in windows { fd.op_destroy(marker); }
    Ok(compact_sub_entry)
}

/// The next issue reserves its indexed address before the LOAD's EX
/// publication. A write from two issues later can instead collide in EX.
fn plan_late_addresses(
    fd: &Funcdata, visits: &VisitedMap, results: &[OpId], indexed: &[OpId],
    idle: &BTreeSet<u64>, phases: &PhaseDecode<'_>,
) -> KunaResult<Vec<(OpId, Option<OpId>)>> {
    let (incoming, outgoing) = issue_edges(fd);
    let empty_entry = phases.arch.with_context_db(|db| {
        matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", fd.get_address()), Ok(1))
    });
    let is_idle = |at: &Address| idle.contains(&at.get_offset());
    let successor = |at: &Address| {
        let next = outgoing.get(&at.get_offset()).copied().flatten()?;
        (incoming.get(&next.get_offset()) == Some(&Some(at)) && at != next
            && contiguous(visits, at, next)).then_some(next)
    };
    let mut reservations = BTreeMap::new();
    for &sample in indexed {
        if let Some(op) = fd.obank().get(sample).filter(|op| op.get_parent().is_some()) {
            reservations.entry(op.get_addr().get_offset()).and_modify(|old| *old = None).or_insert(Some(sample));
        }
    }
    let reserve = |at: &Address| reservations.get(&at.get_offset()).copied().flatten();
    let mut placements = Vec::with_capacity(results.len());
    for &result in results {
        let Some(op) = fd.obank().get(result).filter(|op| op.get_parent().is_some()) else { continue; };
        let Some(register) = op.get_out().and_then(|out| fd.vbank().get(out)) else {
            return Err(sample_error(fd, result, "LOAD address result"));
        };
        let data_source = pcode_constant(fd, op.get_in(2), 1);
        if op.num_input() != 3 || !pcode_size(fd, op.get_in(1), 2)
            || !(data_source || pcode_constant(fd, op.get_in(2), 0))
            || register.get_size() != 2 || register.get_space().get_name() != "register" {
            return Err(sample_error(fd, result, "LOAD address result"));
        }
        let root = op.get_addr();
        // Unlike an absolute DATA operand, the register source can be
        // changed by an already issued, older EX result.
        if !data_source {
            let mut at = root;
            for _ in 0..4 {
                if empty_entry && at == fd.get_address() && !incoming.contains_key(&at.get_offset()) {
                    break;
                }
                at = incoming.get(&at.get_offset()).copied().flatten()
                    .filter(|prior| successor(prior) == Some(at) && is_idle(prior))
                    .ok_or_else(|| sample_error(fd, result, "older LOAD address window"))?;
            }
        }
        let aliases = |ready: OpId| fd.obank().get(ready).unwrap().get_in(1).and_then(|v| fd.vbank().get(v))
            .filter(|v| v.get_size() == 2).map(|v| v.get_addr() == register.get_addr());
        let next = successor(root).ok_or_else(|| sample_error(fd, result, "LOAD address successor"))?;
        let place = if is_idle(next) {
            None
        } else {
            let ready = reserve(next).ok_or_else(|| sample_error(fd, result, "indexed LOAD address sample"))?;
            let alias = aliases(ready).ok_or_else(|| sample_error(fd, result, "indexed LOAD address sample"))?;
            if !preceding_op(fd, result, ready) {
                return Err(sample_error(fd, result, "indexed LOAD address sample"));
            }
            alias.then_some(ready)
        };
        let second = successor(next).ok_or_else(|| sample_error(fd, result, "younger LOAD address arbitration"))?;
        if !is_idle(second) && reserve(second).and_then(aliases) != Some(false) {
            return Err(sample_error(fd, result, "younger LOAD address arbitration"));
        }
        placements.push((result, place));
    }
    Ok(placements)
}

fn lower_pending_word(fd: &mut Funcdata, restore: OpId, before: OpId) -> KunaResult<()> {
    let pending = fd.obank().get(restore).unwrap();
    let mask = pending.get_in(1).unwrap();
    let saved = pending.get_in(2).unwrap();
    let old = pending.get_in(3).unwrap();
    let destination = fd.vbank().get(old).unwrap().get_addr().clone();
    let addr = pending.get_addr().clone();
    // A pre-heritage read can only have one descendant, even while the
    // old marker is being replaced. Capture the mask once before fan-out.
    fd.op_unset_input(restore, 2);
    fd.op_unset_input(restore, 1);
    let capture = fd.new_op(1, addr);
    fd.op_set_opcode(capture, type_op_for(OpCode::CPUI_COPY));
    fd.op_set_input(capture, mask, 0)?;
    let mask = fd.new_unique_out(2, capture)?;
    fd.op_insert_before(capture, restore);
    let addr = address_of(fd, before).clone();
    let old = fd.new_varnode(2, &destination, None);
    let inverse = fd.new_op(1, addr.clone());
    fd.op_set_opcode(inverse, type_op_for(OpCode::CPUI_INT_NEGATE));
    fd.op_set_input(inverse, mask, 0)?;
    let inverse_mask = fd.new_unique_out(2, inverse)?;
    fd.op_insert_before(inverse, before);
    let retain = fd.new_op(2, addr.clone());
    fd.op_set_opcode(retain, type_op_for(OpCode::CPUI_INT_AND));
    fd.op_set_input(retain, old, 0)?;
    fd.op_set_input(retain, inverse_mask, 1)?;
    let retained = fd.new_unique_out(2, retain)?;
    fd.op_insert_before(retain, before);
    let select = fd.new_op(2, addr.clone());
    fd.op_set_opcode(select, type_op_for(OpCode::CPUI_INT_AND));
    fd.op_set_input(select, saved, 0)?;
    fd.op_set_input(select, mask, 1)?;
    let selected = fd.new_unique_out(2, select)?;
    fd.op_insert_before(select, before);
    let merge = fd.new_op(2, addr);
    fd.op_set_opcode(merge, type_op_for(OpCode::CPUI_INT_OR));
    fd.op_set_input(merge, retained, 0)?;
    fd.op_set_input(merge, selected, 1)?;
    fd.new_varnode_out(2, &destination, merge)?;
    fd.op_insert_before(merge, before);
    fd.op_destroy(restore);
    Ok(())
}
// The count sees the first successor's address phase, not its entire issue.
// Only writes explicitly classified as D2 may reach the OF sample.
fn prove_repeat_samples(
    fd: &mut Funcdata, visits: &VisitedMap, samples: &[OpId], d2_write: Option<u64>,
) -> KunaResult<()> {
    let mut successors = BTreeMap::new();
    for &sample in samples {
        let marker = fd.obank().get(sample).unwrap();
        let address = marker.get_addr();
        let following = fd.vbank().get(marker.get_in(1).unwrap()).unwrap().get_offset();
        let Some(visit) = visits.get(address) else {
            return Err(sample_error(fd, sample, "R3 repeat count"));
        };
        let next = address + i64::from(visit.size);
        if next.get_offset() != following || !visits.contains_key(&next) {
            return Err(sample_error(fd, sample, "R3 repeat count"));
        }
        successors.insert(following, sample);
    }
    for (_, id) in fd.obank().iter_all() {
        let op = fd.obank().get(id).unwrap();
        let Some(&sample) = successors.get(&op.get_addr().get_offset()) else { continue };
        if op.get_parent().is_none() { continue; }
        let marker = fd.obank().get(sample).unwrap();
        let register = fd.vbank().get(marker.get_in(2).unwrap()).unwrap();
        let writes = op.get_out().and_then(|out| fd.vbank().get(out))
            .is_some_and(|out| out.overlap_range(register.get_addr(), register.get_size()) >= 0);
        let transfer = exits_issue(fd, op);
        let early = d2_write.is_some_and(|index| userop(fd, op) == Some(index));
        if transfer || (writes && !early) {
            return Err(sample_error(fd, id, "R3 repeat count"));
        }
    }
    for &sample in samples {
        fd.op_destroy(sample);
    }
    Ok(())
}

fn exits_issue(fd: &Funcdata, op: &PcodeOp) -> bool {
    match op.code() {
        OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
            !fd.vbank().get(op.get_in(0).unwrap()).unwrap().is_constant()
        }
        OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => true,
        _ => false,
    }
}

// OF sees the first younger D2 write, but not the immediately older issue's
// EX write. Prove the neighboring issue phases before binding the count.
fn bind_repeat_operands(
    fd: &mut Funcdata, visits: &VisitedMap, samples: &[OpId], phases: &PhaseDecode<'_>,
) -> KunaResult<()> {
    let mut neighbors = BTreeMap::<Address, Vec<OpId>>::new();
    let mut windows = Vec::with_capacity(samples.len());
    for &sample in samples {
        let op = fd.obank().get(sample).unwrap();
        let at = op.get_addr();
        let next = at + i64::from(visits.get(at).ok_or_else(|| sample_error(fd, sample, "repeat OF count"))?.size);
        if !visits.contains_key(&next) {
            return Err(sample_error(fd, sample, "repeat OF successor"));
        }
        let previous = visits.range(..at.clone()).next_back().map(|(a, _)| a)
            .filter(|a| contiguous(visits, a, at));
        let block = op.get_parent().unwrap();
        let incoming = fd.bblocks_ref().block(block);
        if fd.bb_op_head(block) == Some(sample) {
            let direct = incoming.size_in() != 0 && (0..incoming.size_in()).all(|i| {
                fd.bb_op_tail(incoming.get_in(i)).is_some_and(|end| {
                    Some(fd.obank().get(end).unwrap().get_addr()) == previous
                })
            });
            if !direct && (at != fd.get_address() || incoming.size_in() != 0) {
                return Err(sample_error(fd, sample, "repeat OF predecessor"));
            }
        }
        if previous.is_none() && at != fd.get_address() {
            return Err(sample_error(fd, sample, "repeat OF predecessor"));
        }
        if let Some(previous) = previous {
            neighbors.entry(previous.clone()).or_default();
        }
        neighbors.entry(next.clone()).or_default();
        windows.push((sample, previous.cloned(), next));
    }
    for (_, id) in fd.obank().iter_all() {
        let op = fd.obank().get(id).unwrap();
        if op.get_parent().is_some() {
            if let Some(ops) = neighbors.get_mut(op.get_addr()) { ops.push(id); }
        }
    }
    for (sample, previous, next) in windows {
        let live = fd.obank().get(sample).unwrap().get_in(1).unwrap();
        let operand = fd.vbank().get(live).unwrap();
        let mut old_ex = None;
        let mut young_d2 = None;
        for (younger, address) in previous.iter().map(|a| (false, a)).chain([(true, &next)]) {
            let ops = &neighbors[address];
            let ex = ops.iter().copied().find(|&id| phases.register_ex.is_some_and(|index| {
                userop(fd, fd.obank().get(id).unwrap()) == Some(index)
            }));
            for &id in ops {
                let op = fd.obank().get(id).unwrap();
                let marker = userop(fd, op);
                if exits_issue(fd, op) || matches!(op.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
                    || marker.is_some_and(|index| Some(index) == phases.reset || Some(index) == phases.end_unmodeled)
                {
                    return Err(sample_error(fd, sample, "repeat OF issue boundary"));
                }
                let writes = op.get_out().and_then(|v| fd.vbank().get(v))
                    .is_some_and(|out| out.overlap_range(operand.get_addr(), operand.get_size()) >= 0);
                if !writes { continue; }
                if phases.repeat_d2_write.is_some_and(|index| marker == Some(index)) {
                    if younger {
                        let value = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
                        if !value.is_constant() || young_d2.replace(value.get_offset()).is_some() {
                            return Err(sample_error(fd, sample, "repeat OF younger D2 value"));
                        }
                    }
                } else if let Some(ex) = ex {
                    if !younger { old_ex = Some(ex); }
                } else {
                    return Err(sample_error(fd, sample, "repeat OF register write"));
                }
            }
        }
        let size = operand.get_size();
        if let Some(value) = young_d2 {
            let value = fd.new_constant(size, value);
            fd.op_set_input(sample, value, 1)?;
        } else if let Some(before) = old_ex {
            let address = fd.obank().get(before).unwrap().get_addr().clone();
            let register = operand.get_addr().clone();
            let copy = fd.new_op(1, address);
            fd.op_set_opcode(copy, type_op_for(OpCode::CPUI_COPY));
            let input = fd.new_varnode(size, &register, None);
            fd.op_set_input(copy, input, 0)?;
            let value = fd.new_unique_out(size, copy)?;
            fd.op_insert_before(copy, before);
            fd.op_set_input(sample, value, 1)?;
        }
        lower_copy(fd, sample, 1);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Tick,
    Idle,
    RegisterEx,
    DataEx,
    OperandFetch,
    ResetExEnd,
    ResetAdmission,
    StagedData,
    Slot,
    Redirect,
    EndUnmodeled,
    FixedAccess,
    FfVisibility,
    Omitted,
    CompactTrap,
    DataSchedule,
    Copy,
    StatusRead,
    StatusPublish,
}

fn prove_omitted_prefix(fd: &Funcdata, visits: &VisitedMap, markers: &[(OpId, u64, Mark)],
                        omitted: u64, trap: Option<u64>) -> KunaResult<()> {
    let unproved = || KunaError::lowlevel(format!(
        "Unproved Carmel control flow after omitted sequential slot at CODE {:#x}", omitted / 3,
    ));
    let entry = fd.get_address().get_offset();
    let delayed = markers.iter().any(|&(_, _, kind)| kind == Mark::Slot);
    let redirects: Vec<u64> = markers.iter().filter_map(|&(_, offset, kind)|
        (kind == Mark::Redirect).then_some(offset)).collect();
    // One redirect may close a divergent loop that re-enters only the issues
    // this prefix already proved; that shape is checked after the walk.  Any
    // other redirect keeps the blanket refusal, a delayed transfer leaves
    // issues after the redirect and so fails the corridor check, and a trap
    // prefix has no exit to close.
    let closing = (redirects.len() == 1 && trap.is_none()).then(|| redirects[0]);
    if omitted <= entry || (closing.is_none() && (delayed || !redirects.is_empty())) {
        return Err(unproved());
    }
    if let Some(trap) = trap {
        if omitted != entry + 3 || trap != omitted + 3
            || markers.iter().filter(|&&(_, _, kind)| kind == Mark::Omitted).count() != 1
            || markers.iter().filter(|&&(_, _, kind)| kind == Mark::CompactTrap).count() != 1 {
            return Err(unproved());
        }
    }
    let linear = |from: &Address, to: &Address| contiguous(visits, from, to)
        || trap.is_some_and(|trap| from.get_offset() == trap && to.get_offset() == trap + 9);
    let modeled: BTreeSet<_> = markers.iter().filter_map(|&(_, offset, kind)|
        matches!(kind, Mark::Tick | Mark::Idle | Mark::Omitted | Mark::CompactTrap).then_some(offset)).collect();
    let mut returned = None;
    let mut unknown = None;
    let mut backedge = Vec::new();
    let mut first = u64::MAX;
    let mut last = 0;
    let mut stores = 0;
    let graph = fd.bblocks_ref();
    for n in 0..fd.bblocks_get_size() {
        let block = fd.bblocks_get_block(n);
        let edges = graph.block(block);
        let mut previous = None;
        let mut current = fd.bb_op_head(block);
        while let Some(id) = current {
            let op = fd.obank().get(id).unwrap();
            let addr = op.get_addr();
            let offset = addr.get_offset();
            if let Some(trap) = trap {
                if op.code() == OpCode::CPUI_STORE {
                    if offset != trap { return Err(unproved()); }
                    stores += 1;
                }
                if offset <= trap + 9 && op.code() == OpCode::CPUI_LOAD {
                    return Err(unproved());
                }
            }
            if op.get_halt_type() != 0 || matches!(op.code(),
                OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
                || previous.is_some_and(|from| !contiguous(visits, from, addr))
                || (previous.is_none() && edges.size_in() == 0 && offset != entry)
            {
                return Err(unproved());
            }
            if op.code() == OpCode::CPUI_RETURN && returned.replace(offset).is_some() {
                return Err(unproved());
            }
            if !modeled.contains(&offset) && unknown.replace(offset).is_some_and(|old| old != offset) {
                return Err(unproved());
            }
            first = first.min(offset);
            last = last.max(offset);
            previous = Some(addr);
            current = fd.bb_op_next(id);
        }
        let Some(from) = previous else { return Err(unproved()) };
        for edge in 0..edges.size_out() {
            let Some(head) = fd.bb_op_head(edges.get_out(edge)) else { return Err(unproved()) };
            let to = fd.obank().get(head).unwrap().get_addr();
            if Some(from.get_offset()) == closing {
                // Validated against the proved range once the walk is complete.
                backedge.push(to.get_offset());
                continue;
            }
            if !linear(from, to) { return Err(unproved()) }
        }
    }
    if first != entry || unknown.is_some_and(|offset| offset != last) {
        return Err(unproved());
    }
    if closing.is_some() {
        // The redirect must be the function's last proved issue, must carry no
        // return, and must land back inside the issue range this prefix already
        // proved and past the omitted slot, so the loop re-enters modeled code
        // only and never the omitted slot itself.
        let in_corridor = |to: u64| to > omitted && to <= last
            && visits.keys().any(|at| at.get_offset() == to);
        let closed = returned.is_none() && Some(last) == closing
            && !backedge.is_empty() && backedge.iter().all(|&to| in_corridor(to));
        if !closed {
            return Err(KunaError::lowlevel(format!(
                "Unproved Carmel control flow after omitted sequential slot at CODE {:#x} (redirect leaves the proved corridor)",
                omitted / 3,
            )));
        }
    } else if returned != Some(last) {
        return Err(unproved());
    }
    if let Some(trap) = trap {
        let idle: BTreeSet<_> = markers.iter().filter_map(|&(_, offset, kind)|
            (kind == Mark::Idle).then_some(offset)).collect();
        if stores != 2 || last <= trap + 9
            || modeled.range(trap + 10..last).any(|offset| !idle.contains(offset)) {
            return Err(unproved());
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Boundary {
    address: bool,
    ff: bool,
    status: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptionalCells {
    Inc,
    CopyVa2,
}

impl OptionalCells {
    fn cells(self) -> &'static [u32] {
        match self {
            Self::Inc => &[3, 4, 5, 10],
            Self::CopyVa2 => &[7],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellAccess {
    Read,
    Write,
    OptionalWrite(OptionalCells),
}

impl CellOps {
    fn access(self, index: u64) -> Option<CellAccess> {
        if index == self.read { Some(CellAccess::Read) }
        else if index == self.write { Some(CellAccess::Write) }
        else if Some(index) == self.write_inc { Some(CellAccess::OptionalWrite(OptionalCells::Inc)) }
        else if Some(index) == self.write_copy_va2 { Some(CellAccess::OptionalWrite(OptionalCells::CopyVa2)) }
        else { None }
    }
}

#[derive(Clone, Copy)]
enum Event {
    Barrier(bool),
    /// A contiguous issue with no admission marker. It resets the clock proof
    /// but only keeps the DATA writeback window if this path has issued a
    /// store; otherwise no writeback can be in flight.
    Boundary(bool),
    ResetData,
    Tick(OpId, bool, u32),
    DataAdvance(u8),
    Read(OpId, bool, usize),
    IssueSlot(OpId),
    FfFetch(OpId),
    FfVisibility(bool),
    RawFfRead(OpId),
    OfWord(OpId),
    RawLoad(OpId),
    DataStore(bool),
    OlderWb(OpId),
    OpaqueTransfer(OpId),
    Cell(OpId, u32, CellAccess),
    ReadStatus(OpId, bool),
    StatusPublish,
    StatusUnknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Proof {
    age: usize,
    entry_ages: u8,
    ff: u8,
    slot_offsets: u8,
    untyped_wb: u8,
    typed_wb: u8,
    /// Some issue on this path has issued a DATA store, so an unproved
    /// pipeline age may still hide its writeback.
    store_seen: bool,
    cells: u128,
    status: u8,
}

impl Proof {
    const ENTRY: Self = Self { age: 0, entry_ages: ANY_ENTRY_AGE, ff: FF_UNKNOWN,
        slot_offsets: u8::MAX, untyped_wb: OLDER_WB, typed_wb: 0, store_seen: true, cells: 0,
        status: STATUS_UNKNOWN };
    const TOP: Self = Self { age: CLOCKS, entry_ages: 0, ff: 0,
        slot_offsets: 0, untyped_wb: 0, typed_wb: 0, store_seen: false, cells: u128::MAX, status: 0 };

    fn join(self, other: Self) -> Self {
        // Status is either the entry input or a proved published EST on
        // every path. A join of the two is not a usable sample.
        Self { age: self.age.min(other.age), entry_ages: self.entry_ages | other.entry_ages, ff: self.ff | other.ff,
            slot_offsets: self.slot_offsets | other.slot_offsets,
            untyped_wb: self.untyped_wb | other.untyped_wb,
            typed_wb: self.typed_wb | other.typed_wb,
            store_seen: self.store_seen || other.store_seen,
            cells: self.cells & other.cells,
            status: match self.status | other.status {
                status @ (0 | STATUS_ENTRY | STATUS_PUBLISHED) => status,
                _ => STATUS_UNKNOWN,
            } }
    }

    fn cell_bit(self, cell: u32) -> Option<u128> {
        let mask = 1u32.checked_shl(cell)?;
        if cell == VAR1_CELL {
            self.slot_offsets.is_power_of_two()
                .then(|| 1u128 << (VAR1_CELL_SHIFT + self.slot_offsets.trailing_zeros()))
        } else if GLOBAL_ISSUE_CELLS & mask != 0 {
            Some(u128::from(mask) << GLOBAL_CELL_SHIFT)
        } else {
            (mask & SLOTTED_ISSUE_CELLS != 0 && self.slot_offsets.is_power_of_two())
                .then(|| u128::from(mask) << (self.slot_offsets.trailing_zeros() * SLOTTED_CELLS))
        }
    }

    fn invalidate_current_cells(self, known: u32) -> u128 {
        let unknown = SLOTTED_ISSUE_CELLS & !known;
        let mut valid = self.cells & !(u128::from(GLOBAL_ISSUE_CELLS & !known) << GLOBAL_CELL_SHIFT);
        if unknown != 0 && valid != 0 {
            let mut slots = self.slot_offsets;
            while slots != 0 {
                valid &= !(u128::from(unknown) << (SLOTTED_CELLS * slots.trailing_zeros()));
                slots &= slots - 1;
            }
        }
        if known & (1 << VAR1_CELL) == 0 {
            valid &= !(u128::from(self.slot_offsets) << VAR1_CELL_SHIFT);
        }
        valid
    }
}

impl Event {
    fn advance(self, proof: Proof) -> Proof {
        match self {
            // lower_control proved the window and already placed the surviving
            // EX and WB effects. No canceled RA/OF DATA accesses reach here.
            Self::ResetData => Proof { untyped_wb: 0, typed_wb: 0, store_seen: false,
                ..Self::Barrier(false).advance(proof) },
            Self::Barrier(keep_ff) => Proof {
                age: 0,
                entry_ages: ANY_ENTRY_AGE,
                ff: if keep_ff { proof.ff } else { FF_UNKNOWN | (proof.ff & FF_OLDER) },
                slot_offsets: u8::MAX,
                untyped_wb: WB_WINDOW,
                typed_wb: proof.typed_wb,
                store_seen: true,
                cells: 0,
                status: proof.status,
            },
            Self::Boundary(keep_ff) => Proof {
                age: 0,
                entry_ages: ANY_ENTRY_AGE,
                ff: if keep_ff { proof.ff } else { FF_UNKNOWN | (proof.ff & FF_OLDER) },
                slot_offsets: u8::MAX,
                untyped_wb: if proof.store_seen { WB_WINDOW } else { proof.untyped_wb },
                typed_wb: proof.typed_wb,
                store_seen: proof.store_seen,
                cells: 0,
                status: proof.status,
            },
            Self::FfVisibility(late) => Proof { ff: if late { FF_OLDER } else { FF_LIVE }, ..proof },
            Self::Tick(_, late, known_cells) => Proof {
                age: (proof.age + 1).min(CLOCKS),
                entry_ages: ((proof.entry_ages << 1) & ANY_ENTRY_AGE) | (proof.entry_ages & MATURE_ENTRY),
                ff: if late { FF_OLDER } else { FF_LIVE },
                slot_offsets: proof.slot_offsets.rotate_left(1),
                untyped_wb: (proof.untyped_wb << 1) & WB_WINDOW,
                typed_wb: (proof.typed_wb << 1) & WB_WINDOW,
                store_seen: proof.store_seen,
                cells: proof.invalidate_current_cells(known_cells),
                status: proof.status,
            },
            Self::DataAdvance(clocks) => Proof {
                untyped_wb: (proof.untyped_wb << clocks) & WB_WINDOW,
                typed_wb: (proof.typed_wb << clocks) & WB_WINDOW,
                ..proof
            },
            Self::DataStore(typed) => Proof {
                untyped_wb: proof.untyped_wb | u8::from(!typed),
                typed_wb: proof.typed_wb | u8::from(typed),
                store_seen: true,
                ..proof
            },
            Self::Cell(_, cell, CellAccess::Write | CellAccess::OptionalWrite(_)) => Proof {
                cells: proof.cells | proof.cell_bit(cell).unwrap_or(0),
                ..proof
            },
            Self::ReadStatus(..) if proof.status != 0 && !matches!(proof.status, STATUS_ENTRY | STATUS_PUBLISHED) => {
                Proof { status: STATUS_UNKNOWN, ..proof }
            }
            Self::StatusPublish if matches!(proof.status, STATUS_ENTRY | STATUS_PUBLISHED) => {
                Proof { status: STATUS_PUBLISHED, ..proof }
            }
            Self::StatusUnknown => Proof { status: STATUS_UNKNOWN, ..proof },
            _ => proof,
        }
    }
}

#[derive(Default)]
struct Trace {
    first: Option<Address>,
    last: Option<Address>,
    events: Vec<Event>,
    redirect_edges: i32,
    data_refilled: bool,
}

fn contiguous(visits: &VisitedMap, from: &Address, to: &Address) -> bool {
    from == to || visits.get(from).is_some_and(|visit| from + i64::from(visit.size) == *to)
}

fn incoming_proofs(
    fd: &Funcdata, visits: &VisitedMap, blocks: &[BlockId], traces: &[Trace], issue_cells: bool, entry_wb_empty: bool,
) -> Vec<Proof> {
    let graph = fd.bblocks_ref();
    let mut inputs = vec![Proof::TOP; blocks.len()];
    let mut exits = inputs.clone();
    let mut queue: VecDeque<_> = (0..blocks.len()).collect();
    let mut queued = vec![true; blocks.len()];
    while let Some(i) = queue.pop_front() {
        queued[i] = false;
        let block = graph.block(blocks[i]);
        let trace = &traces[i];
        let proof = if i == 0 && block.size_in() == 0 && trace.first.as_ref() == Some(fd.get_address()) {
            // A real function entry observes its supplied register values,
            // unlike an unproved intra-function redirect or loop backedge.
            Proof { entry_ages: 1, ff: FF_LIVE, slot_offsets: 1,
                untyped_wb: if entry_wb_empty { 0 } else { OLDER_WB },
                store_seen: !entry_wb_empty,
                cells: if issue_cells { u128::MAX } else { 0 }, status: STATUS_ENTRY, ..Proof::ENTRY }
        } else if i == 0 || block.size_in() == 0 {
            Proof::ENTRY
        } else {
            (0..block.size_in()).map(|edge| {
                let source = graph.block(block.get_in(edge));
                let predecessor = source.get_index() as usize;
                let prior = &traces[predecessor];
                if source.size_out() <= prior.redirect_edges {
                    exits[predecessor]
                } else if prior.data_refilled {
                    Proof { untyped_wb: exits[predecessor].untyped_wb,
                        typed_wb: exits[predecessor].typed_wb,
                        store_seen: exits[predecessor].store_seen, ..Proof::ENTRY }
                } else {
                    match prior.last.as_ref().zip(trace.first.as_ref()) {
                        Some((from, to)) if contiguous(visits, from, to) => exits[predecessor],
                        _ => Proof { typed_wb: exits[predecessor].typed_wb, ..Proof::ENTRY },
                    }
                }
            }).fold(Proof::TOP, Proof::join)
        };
        inputs[i] = proof;
        let exit = trace.events.iter().fold(proof, |p, event| event.advance(p));
        if exit != exits[i] {
            exits[i] = exit;
            for edge in 0..block.size_out() {
                let successor = graph.block(block.get_out(edge)).get_index() as usize;
                if !queued[successor] {
                    queued[successor] = true;
                    queue.push_back(successor);
                }
            }
        }
    }
    inputs
}

fn copy_before(fd: &mut Funcdata, marker: OpId, source: VarnodeId, destination: &Address) -> KunaResult<()> {
    let addr = fd.obank().get(marker).unwrap().get_addr().clone();
    let op = fd.new_op(1, addr);
    fd.op_set_opcode(op, type_op_for(OpCode::CPUI_COPY));
    fd.op_set_input(op, source, 0)?;
    fd.new_varnode_out(1, destination, op)?;
    fd.op_insert_before(op, marker);
    Ok(())
}

#[derive(Default)]
struct DataIssue {
    incoming: Option<(OpId, OpId)>,
    joined: bool,
    outgoing: Option<(OpId, OpId)>,
    clock: Option<OpId>,
    delay_clocks: u8,
    refill: u8,
    reads: [Option<(OpId, OpId)>; 4],
    store: Option<OpId>,
    query: Option<OpId>,
    faults: [Option<OpId>; 2],
    entry_admission: Option<OpId>,
    operand_cells: [Option<OpId>; 4],
    compact_sub_entry: bool,
    address_admission: Option<OpId>,
    alu1_retained_right: Option<OpId>,
    alu1_mask: Option<OpId>,
    alu1_reused_result: Option<OpId>,
    alu1_result: Option<OpId>,
    io_operand: Option<OpId>,
    io_result: Option<OpId>,
    ff_fetch: Option<OpId>,
    ff_captures: [Option<OpId>; 2],
    ff_visibility: Option<OpId>,
    raw_loads: Vec<OpId>,
    terminal_return: Option<OpId>,
    barrier: bool,
}

#[derive(Default)]
struct DataWindow {
    // The abstract age proof must agree with the concrete reaching STOREs.
    reads: BTreeMap<OpId, u8>,
    queries: BTreeMap<OpId, bool>,
    terminals: BTreeSet<OpId>,
    moves: Vec<(OpId, OpId, Option<OpId>)>,
}

fn address_of(fd: &Funcdata, id: OpId) -> &Address {
    fd.obank().get(id).unwrap().get_addr()
}

fn record_one<T>(slot: &mut Option<T>, value: T, barrier: &mut bool) {
    *barrier |= slot.replace(value).is_some();
}

fn data_edge(fd: &Funcdata, issues: &mut BTreeMap<u64, DataIssue>, from: OpId, to: OpId) {
    let (from_addr, to_addr) = (address_of(fd, from), address_of(fd, to));
    if from_addr != to_addr {
        let edge = (from, to);
        let issue = issues.entry(from_addr.get_offset()).or_default();
        record_one(&mut issue.outgoing, edge, &mut issue.barrier);
        let issue = issues.entry(to_addr.get_offset()).or_default();
        record_one(&mut issue.incoming, edge, &mut issue.joined);
    }
}

fn preceding_op(fd: &Funcdata, a: OpId, b: OpId) -> bool {
    let (left, right) = (fd.obank().get(a).unwrap(), fd.obank().get(b).unwrap());
    if left.get_parent() != right.get_parent() {
        return fd.bblocks_ref().dominates(left.get_parent().unwrap(), right.get_parent());
    }
    let mut next = fd.bb_op_next(a);
    while let Some(op) = next {
        if op == b { return true; }
        next = fd.bb_op_next(op);
    }
    false
}

// Check possible (not just dominating) paths to a closed arbitration stop.
// The source ops cannot be in the stop's own two-op block.
fn fault_follows(fd: &Funcdata, fault: OpId, sources: impl Iterator<Item = OpId> + Clone) -> bool {
    let graph = fd.bblocks_ref();
    let address = address_of(fd, fault);
    let stop = fd.obank().get(fault).unwrap().get_parent().unwrap();
    let mut seen = BTreeSet::from([stop]);
    let mut pending = vec![stop];
    while let Some(block) = pending.pop() {
        let edges = graph.block(block);
        for edge in 0..edges.size_in() {
            let prior = edges.get_in(edge);
            if fd.bb_op_tail(prior).is_some_and(|tail| address_of(fd, tail) == address)
                && seen.insert(prior) {
                if sources.clone().any(|id| fd.obank().get(id).unwrap().get_parent() == Some(prior)) {
                    return true;
                }
                // A block may contain the preceding issue's tail as well as
                // this issue's entry; do not walk past that entry.
                if fd.bb_op_head(prior).is_some_and(|head| address_of(fd, head) == address) {
                    pending.push(prior);
                }
            }
        }
    }
    false
}

fn pcode_size(fd: &Funcdata, vn: Option<VarnodeId>, size: i32) -> bool {
    vn.and_then(|id| fd.vbank().get(id)).is_some_and(|vn| vn.get_size() == size)
}

fn pcode_constant(fd: &Funcdata, vn: Option<VarnodeId>, value: u64) -> bool {
    vn.and_then(|id| fd.vbank().get(id))
        .is_some_and(|vn| vn.is_constant() && vn.get_offset() == value)
}

fn same_word(fd: &Funcdata, a: Option<VarnodeId>, b: Option<VarnodeId>) -> bool {
    a.and_then(|id| fd.vbank().get(id)).zip(b.and_then(|id| fd.vbank().get(id)))
        .is_some_and(|(a, b)| a.get_size() == 2 && b.get_size() == 2 && a.get_addr() == b.get_addr())
}

/// An incoming `RMx` register carries a modulo window whose derived alignment
/// (`RMx_ALIGN`) is otherwise an undefined caller-side input. Recompute it at
/// the function entry when the function reads it, so the emitted C has a
/// defined value for the implicit-window path.
fn seed_modulo_alignment(fd: &mut Funcdata, translate: &dyn EngineTranslate,
    arch: &Architecture) -> KunaResult<()> {
    let Some(first) = fd.obank().iter_all().filter_map(|(_, id)| {
        let op = fd.obank().get(id)?;
        (op.get_parent().is_some() && op.get_addr() == fd.get_address()).then_some(id)
    }).min() else { return Ok(()) };
    let Some(root) = fd.obank().get(first).and_then(|op| op.get_parent()) else { return Ok(()) };
    let Some(head) = fd.bb_op_head(root) else { return Ok(()) };
    for (modulus, alignment) in [(b"RM0", b"RM0_ALIGN"), (b"RM2", b"RM2_ALIGN"),
        (b"RM4", b"RM4_ALIGN"), (b"RM6", b"RM6_ALIGN")] {
        let aligned = translate.get_register_varnode(alignment)
            .map_err(|_| KunaError::lowlevel("Carmel modulo alignment register is missing"))?;
        // The derived alignment is a separate architectural register: a
        // caller can leave any value in it, and a tracked entry supplies the
        // live one. Only synthesize the derivation when the entry leaves the
        // register untracked.
        let tracked = aligned.space.as_ref().is_some_and(|space| {
            arch.with_context_db(|db| db.get_tracked_set(fd.get_address()).iter().any(|value| {
                value.loc.offset == aligned.offset && value.loc.size == aligned.size
                    && value.loc.space.as_ref()
                        .is_some_and(|tracked| tracked.get_index() == space.get_index())
            }))
        });
        if tracked { continue; }
        let read = fd.obank().iter_all().any(|(_, id)| {
            let op = fd.obank().get(id).unwrap();
            (0..op.num_input()).any(|slot| op.get_in(slot).and_then(|vn| fd.vbank().get(vn))
                .is_some_and(|vn| vn.get_space().get_name() == "register"
                    && vn.get_size() == 2 && vn.get_offset() == aligned.offset))
        });
        if !read { continue; }
        let modulo = translate.get_register_varnode(modulus)
            .map_err(|_| KunaError::lowlevel("Carmel modulo register is missing"))?;
        let space = modulo.space.ok_or_else(|| KunaError::lowlevel("Carmel modulo register has no space"))?;
        let at = fd.get_address().clone();
        let address = || Address::new(Rc::clone(&space), modulo.offset);
        let mut folded = fd.new_varnode(2, &address(), None);
        for (index, shift) in [1u64, 2, 4, 8].into_iter().enumerate() {
            let amount = fd.new_constant(2, shift);
            let right = fd.new_op(2, at.clone());
            fd.op_set_opcode(right, type_op_for(OpCode::CPUI_INT_RIGHT));
            fd.op_set_input(right, folded, 0)?;
            fd.op_set_input(right, amount, 1)?;
            let shifted = fd.new_unique_out(2, right)?;
            fd.op_insert_before(right, head);
            // The first folded word is a free register read, so each use needs
            // its own free copy; later folds have a defining op.
            let left = if index == 0 { fd.new_varnode(2, &address(), None) } else { folded };
            let combine = fd.new_op(2, at.clone());
            fd.op_set_opcode(combine, type_op_for(OpCode::CPUI_INT_OR));
            fd.op_set_input(combine, left, 0)?;
            fd.op_set_input(combine, shifted, 1)?;
            folded = fd.new_unique_out(2, combine)?;
            fd.op_insert_before(combine, head);
        }
        let negate = fd.new_op(1, at);
        fd.op_set_opcode(negate, type_op_for(OpCode::CPUI_INT_NEGATE));
        fd.op_set_input(negate, folded, 0)?;
        fd.new_varnode_out(2, &Address::new(space, aligned.offset), negate)?;
        fd.op_insert_before(negate, head);
    }
    Ok(())
}

impl PhaseDecode<'_> {
    fn data_clock(&self, index: u64) -> bool {
        index == self.tick || self.idle_tick == Some(index)
            || self.cells.is_some_and(|cells| cells.tick == index)
    }

    fn data_access(&self, fd: &Funcdata, id: OpId, space: u64, write: bool) -> Option<OpId> {
        let mark = fd.obank().get(id)?;
        let mut next = fd.bb_op_next(id)?;
        if write && self.staged_data.is_some()
            && userop(fd, fd.obank().get(next)?) == self.staged_data {
            next = fd.bb_op_next(next)?;
        }
        let op = fd.obank().get(next)?;
        let kind = if write { OpCode::CPUI_STORE } else { OpCode::CPUI_LOAD };
        (mark.num_input() == if write { 4 } else { 3 }
            && mark.get_out().is_none()
            && pcode_size(fd, mark.get_in(if write { 3 } else { 2 }), 1)
            && pcode_constant(fd, mark.get_in(if write { 3 } else { 2 }), 1)
            && op.get_addr() == mark.get_addr() && op.code() == kind
            && pcode_constant(fd, op.get_in(0), space)
            && same_word(fd, mark.get_in(1), op.get_in(1))
            && if write { same_word(fd, mark.get_in(2), op.get_in(2)) }
                else { pcode_size(fd, op.get_out(), 2) }).then_some(next)
    }

    fn plan_data_window(
        &self, fd: &Funcdata, visits: &VisitedMap, blocks: &[BlockId], resets: &BTreeSet<u64>,
        traces: &[Trace], data_delays: &BTreeMap<u64, u8>,
        compact_sub_entry: bool,
    ) -> KunaResult<DataWindow> {
        let mut plan = DataWindow::default();
        if !traces.iter().any(|trace| trace.events.iter().any(|event| matches!(
            event, Event::OfWord(_) | Event::OlderWb(_) | Event::DataStore(true)))) {
            return Ok(plan);
        }
        let data = self.data.unwrap();
        let space = fd.get_arch().manage().get_space_by_name("data")
            .ok_or_else(|| KunaError::lowlevel("Missing Carmel DATA space"))?.get_index() as u64;
        let graph = fd.bblocks_ref();
        let mut issues = BTreeMap::<u64, DataIssue>::new();
        for &block in blocks {
            let mut previous = None;
            let mut current = fd.bb_op_head(block);
            while let Some(id) = current {
                let op = fd.obank().get(id).unwrap();
                if let Some(prior) = previous {
                    data_edge(fd, &mut issues, prior, id);
                }
                let offset = op.get_addr().get_offset();
                let issue = issues.entry(offset).or_default();
                issue.compact_sub_entry = compact_sub_entry && offset == fd.get_address().get_offset();
                let marker = userop(fd, op);
                let refill = data_delays.get(&offset).copied().unwrap_or(0);
                issue.barrier |= op.get_halt_type() != 0
                    || (exits_issue(fd, op) && !(refill == 1 && op.code() == OpCode::CPUI_BRANCH))
                    || resets.contains(&offset)
                    || (0..op.num_input()).filter(|&i| i != 0 || refill != 1 || op.code() != OpCode::CPUI_BRANCH)
                        .filter_map(|i| op.get_in(i)).chain(op.get_out())
                        .filter_map(|vn| fd.vbank().get(vn))
                        .any(|vn| !vn.is_constant() && !matches!(vn.get_space().get_name(), "register" | "unique"));
                match op.code() {
                    OpCode::CPUI_CALLOTHER => match marker {
                        Some(index) if self.data_clock(index) => record_one(&mut issue.clock, id, &mut issue.barrier),
                        Some(index) if self.delay_tick == Some(index) && refill == 1 => {
                            issue.clock = Some(id);
                            issue.delay_clocks += 1;
                        }
                        Some(index) if data.delay == Some(index) && refill == 1 => {
                            if pcode_constant(fd, op.get_in(1), u64::from(refill)) {
                                issue.refill = refill;
                            } else if !pcode_constant(fd, op.get_in(1), 0) {
                                issue.barrier = true;
                            }
                        }
                        Some(index) if data.indexed_address == Some(index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_in(1), 2)
                            && op.get_out().is_none() => {}
                        Some(index) if data.late_address == Some(index)
                            && op.num_input() == 3 && pcode_size(fd, op.get_in(1), 2)
                            && pcode_size(fd, op.get_out(), 2) => {}
                        Some(index) if index == data.reserve => {
                            if let Some((slot, access)) = issue.reads.iter_mut().find(|slot| slot.is_none())
                                .zip(self.data_access(fd, id, space, false)) {
                                *slot = Some((id, access));
                            } else {
                                issue.barrier = true;
                            }
                        }
                        Some(index) if index == data.commit => {
                            if let Some(store) = self.data_access(fd, id, space, true) {
                                record_one(&mut issue.store, store, &mut issue.barrier);
                            } else {
                                issue.barrier = true;
                            }
                        }
                        Some(index) if self.entry_admission == Some(index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_out(), 1)
                            && (pcode_constant(fd, op.get_in(1), 1) || pcode_constant(fd, op.get_in(1), 2)) => {
                            record_one(&mut issue.entry_admission, id, &mut issue.barrier);
                        }
                        Some(index) if data.older == Some(index) && op.num_input() == 1
                            && pcode_size(fd, op.get_out(), 4) => {
                            record_one(&mut issue.query, id, &mut issue.barrier);
                        }
                        Some(index) if data.conflict == Some(index) && op.num_input() == 1
                            && op.get_out().is_none() => {
                            if let Some(slot) = issue.faults.iter_mut().find(|slot| slot.is_none()) {
                                *slot = Some(id);
                            } else {
                                issue.barrier = true;
                            }
                        }
                        Some(index) if self.staged_data == Some(index) && op.num_input() == 1
                            && op.get_out().is_none() => {}
                        Some(index) if issue.compact_sub_entry && self.entry_admission == Some(index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_out(), 1)
                            && pcode_constant(fd, op.get_in(1), 1) => {
                            record_one(&mut issue.address_admission, id, &mut issue.barrier);
                        }
                        Some(index) if self.status.is_some_and(|status| status.publish == index)
                            && op.num_input() == 1 && op.get_out().is_none() => {}
                        Some(index) if self.status.is_some_and(|status| status.read == index)
                            && op.num_input() == 3 && pcode_size(fd, op.get_in(1), 2)
                            && pcode_size(fd, op.get_out(), 2)
                            && (pcode_constant(fd, op.get_in(2), 0) || pcode_constant(fd, op.get_in(2), 1)) => {}
                        Some(index) if self.ff.is_some_and(|ff| ff.fetch == index)
                            && op.num_input() == 3 && pcode_size(fd, op.get_in(1), 2)
                            && pcode_size(fd, op.get_in(2), 2) && pcode_size(fd, op.get_out(), 2) => {
                            record_one(&mut issue.ff_fetch, id, &mut issue.barrier);
                        }
                        Some(index) if self.ff.is_some_and(|ff| ff.capture == index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_in(1), 2)
                            && pcode_size(fd, op.get_out(), 2) => {
                            if let Some(slot) = issue.ff_captures.iter_mut().find(|slot| slot.is_none()) {
                                *slot = Some(id);
                            } else {
                                issue.barrier = true;
                            }
                        }
                        Some(index) if self.ff.is_some_and(|ff| ff.visibility == index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_in(1), 1)
                            && pcode_constant(fd, op.get_in(1), 1) && op.get_out().is_none() => {
                            record_one(&mut issue.ff_visibility, id, &mut issue.barrier);
                        }
                        Some(index) if self.cells.is_some_and(|cells| cells.read == index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_in(1), 1)
                            && pcode_constant(fd, op.get_in(1), 5) && pcode_size(fd, op.get_out(), 8) => {
                            record_one(&mut issue.alu1_mask, id, &mut issue.barrier);
                        }
                        Some(index) if self.cells.is_some_and(|cells| cells.read == index)
                            && op.num_input() == 2 && pcode_size(fd, op.get_in(1), 1)
                            && pcode_size(fd, op.get_out(), 8) => {
                            let cell = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
                            match (cell.is_constant(), cell.get_offset()) {
                                (true, 4) if issue.compact_sub_entry =>
                                    record_one(&mut issue.alu1_retained_right, id, &mut issue.barrier),
                                (true, 10) => record_one(&mut issue.alu1_reused_result, id, &mut issue.barrier),
                                (true, 17) => record_one(&mut issue.io_operand, id, &mut issue.barrier),
                                _ => issue.barrier = true,
                            }
                        }
                        Some(index) if self.cells.is_some_and(|cells| cells.write == index)
                            && op.num_input() == 3 && op.get_out().is_none()
                            && pcode_size(fd, op.get_in(2), 8) => {
                            let cell = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
                            if cell.is_constant() && cell.get_size() == 1 && (3..=6).contains(&cell.get_offset()) {
                                record_one(&mut issue.operand_cells[cell.get_offset() as usize - 3], id,
                                    &mut issue.barrier);
                            } else if cell.is_constant() && cell.get_size() == 1 && cell.get_offset() == 10 {
                                record_one(&mut issue.alu1_result, id, &mut issue.barrier);
                            } else if cell.is_constant() && cell.get_size() == 1 && cell.get_offset() == 17 {
                                record_one(&mut issue.io_result, id, &mut issue.barrier);
                            } else {
                                issue.barrier = true;
                            }
                        }
                        _ => issue.barrier = true,
                    },
                    OpCode::CPUI_LOAD => {
                        issue.raw_loads.push(id);
                        issue.barrier |= !issue.reads.iter().flatten().any(|&(_, read)| read == id);
                    }
                    OpCode::CPUI_STORE => issue.barrier |= issue.store != Some(id),
                    OpCode::CPUI_RETURN => {
                        issue.terminal_return = Some(id);
                        issue.barrier = true;
                    }
                    _ => {}
                }
                previous = current;
                current = fd.bb_op_next(id);
            }
            let Some(tail) = previous else { continue };
            let edges = graph.block(block);
            for edge in 0..edges.size_out() {
                let target = edges.get_out(edge);
                let Some(head) = fd.bb_op_head(target) else {
                    issues.get_mut(&address_of(fd, tail).get_offset()).unwrap().barrier = true;
                    continue;
                };
                if address_of(fd, tail) != address_of(fd, head) {
                    data_edge(fd, &mut issues, tail, head);
                } else if edges.get_index() >= graph.block(target).get_index() {
                    let issue = issues.get_mut(&address_of(fd, tail).get_offset()).unwrap();
                    // The DSP port stop is terminal for this execution. It is
                    // the only permitted intrainstruction back edge.
                    issue.barrier |= target != block || edges.size_out() != 1
                        || !issue.faults.contains(&Some(head)) || fd.bb_op_next(head) != Some(tail)
                        || fd.obank().get(tail).unwrap().code() != OpCode::CPUI_BRANCH;
                }
            }
            if edges.size_out() == 0 {
                issues.get_mut(&address_of(fd, tail).get_offset()).unwrap().barrier = true;
            }
        }
        for issue in issues.values_mut() {
            issue.barrier |= !issue.proves_clock(fd, visits);
            if !issue.barrier {
                if let Some(query) = issue.query {
                    plan.queries.insert(query, false);
                }
            }
        }

        let next = |issue: &DataIssue| {
            let (tail, head) = issue.outgoing?;
            let (from, to) = (address_of(fd, tail), address_of(fd, head));
            let younger = issues.get(&to.get_offset())?;
            // Local OF timing remains provable at a join when every
            // incoming edge has drained WB, but never move a store across it.
            (!issue.barrier && !younger.barrier && !issue.joined && !younger.joined
                && younger.incoming == Some((tail, head))
                && to != fd.get_address() && from.get_offset() < to.get_offset()
                && (issue.refill != 0 || contiguous(visits, from, to))).then_some((younger, 1 + issue.refill))
        };
        let mut defer = BTreeSet::new();
        // Iterate by address only to keep the proved forward moves ordered;
        // the two clock advances themselves come exclusively from CFG edges.
        for issue in issues.values() {
            let Some(store) = issue.store else { continue };
            // A proved compact entry has no younger OF in the WB window;
            // its conditional store must not move across the merge.
            if issue.compact_sub_entry && !issue.barrier { continue; }
            let ordered = defer.remove(&store);
            // Redirect refill can occupy age one while target OF still
            // shares the age-two arbitration and writeback clock.
            let mut window = [None; 2];
            let mut stage = issue;
            let mut age = 0;
            while let Some((younger, step)) = next(stage) {
                age += step;
                if age > 2 { break; }
                window[usize::from(age - 1)] = Some(younger);
                if age == 2 { break; }
                stage = younger;
            }
            let [one, Some(two)] = window else {
                if ordered { return Err(sample_error(fd, store, "ordered DATA writeback drain")); }
                // The next issue can be a terminal RETURN with no clock of its
                // own. Its D2 link reads still precede the older store's WB in
                // hardware, so publish the store behind those raw loads.
                if window.iter().all(Option::is_none) && !issue.joined && issue.refill == 0 {
                    if let Some((tail, head)) = issue.outgoing {
                        let younger = issues.get(&address_of(fd, head).get_offset()).unwrap();
                        if address_of(fd, tail).get_offset() < address_of(fd, head).get_offset()
                            && younger.incoming == Some((tail, head))
                            && younger.terminal_return.is_some()
                            && younger.reads.iter().all(Option::is_none) && younger.store.is_none()
                            && !younger.raw_loads.is_empty()
                            && younger.raw_loads.iter().all(|&load| preceding_op(fd, store, load))
                        {
                            for &load in &younger.raw_loads {
                                *plan.reads.entry(load).or_default() |= WB_AGE_ONE;
                            }
                            let terminal = younger.terminal_return.unwrap();
                            plan.terminals.insert(terminal);
                            plan.moves.push((store, terminal, None));
                            continue;
                        }
                    }
                }
                continue;
            };
            if !ordered && one.is_none_or(|one| one.reads[0].is_none()) && two.reads[0].is_none() { continue; }
            if two.reads[0].is_some() && two.query.is_none() {
                return Err(sample_error(fd, store, "guarded DATA age-two writeback"));
            }
            let drain = two.clock.unwrap();
            if !preceding_op(fd, store, drain)
                || two.query.is_some_and(|query| !preceding_op(fd, store, query))
                || one.into_iter().chain([two]).flat_map(|younger| younger.reads.iter().flatten())
                    .any(|&(_, load)| !preceding_op(fd, store, load)) {
                return Err(sample_error(fd, store, "dominating DATA writeback"));
            }
            for (younger, age) in one.into_iter().map(|one| (one, WB_AGE_ONE)).chain([(two, WB_AGE_TWO)]) {
                for &(mark, _) in younger.reads.iter().flatten() {
                    *plan.reads.entry(mark).or_default() |= age;
                }
                if let Some(next_store) = younger.store {
                    defer.insert(next_store);
                }
            }
            if let Some(query) = two.query {
                plan.queries.insert(query, true);
            }
            plan.moves.push((store, drain, two.query));
        }
        Ok(plan)
    }
}

impl DataIssue {
    fn proves_clock(&self, fd: &Funcdata, visits: &VisitedMap) -> bool {
        let Some(clock) = self.clock else { return false };
        let Some((tail, next)) = self.outgoing else { return false };
        let at = address_of(fd, clock);
        let Some(visit) = visits.get(at) else { return false; };
        let straight = self.refill == 0 && matches!(visit.size, 3 | 6)
            && contiguous(visits, at, address_of(fd, next));
        let split = self.refill == 1 && matches!(visit.size, 12 | 15 | 18)
            && self.delay_clocks == 2 && self.store.is_some() && self.reads[0].is_none()
            && at + i64::from(visit.size) <= *address_of(fd, next);
        if !(straight || split)
            || (at == fd.get_address() && self.incoming.is_some())
            || (tail != clock && !preceding_op(fd, clock, tail))
            || self.store.is_some_and(|store| {
                (!self.compact_sub_entry && !preceding_op(fd, store, clock))
                    || self.reads.iter().flatten().any(|&(_, load)| !preceding_op(fd, load, store))
            }) {
            return false;
        }
        let reads = self.reads.iter().flatten().count();
        let publishes_cells = self.operand_cells.iter().any(Option::is_some)
            || self.alu1_result.is_some() || self.alu1_mask.is_some()
            || self.alu1_reused_result.is_some() || self.io_operand.is_some() || self.io_result.is_some();
        let samples_ff = self.ff_fetch.is_some() || self.ff_visibility.is_some()
            || self.ff_captures.iter().any(Option::is_some);
        let cell_writes = self.operand_cells.iter().flatten().copied().chain(self.alu1_result).chain(self.io_result);
        let cell_reads = self.alu1_mask.into_iter().chain(self.alu1_reused_result)
            .chain(self.io_operand).chain(self.alu1_retained_right);
        let ff_stages = self.ff_fetch.into_iter().chain(self.ff_captures.iter().flatten().copied())
            .chain(self.ff_visibility);
        // A qualified packed transaction may bypass all OF operations. Its
        // one exit is still dominated by the common completion clock.
        let clock_op = fd.obank().get(clock).unwrap();
        let packed = self.entry_admission.is_some_and(|admission|
            matches!(reads, 2 | 4) && self.query.is_some() && self.store.is_none()
            && !samples_ff && self.alu1_mask.is_none() && self.alu1_result.is_none()
            && self.operand_cells[3].is_none()
            && pcode_size(fd, clock_op.get_in(2), 2)
            && self.alu1_reused_result.is_none() && self.io_operand.is_none() && self.io_result.is_none()
            && pcode_constant(fd, clock_op.get_in(2), 0x0038)
            && self.reads.iter().flatten().all(|&(mark, load)|
                preceding_op(fd, admission, mark) && !preceding_op(fd, clock, load)));
        if !self.compact_sub_entry && !packed && (reads == 4 || self.entry_admission.is_some()) {
            return false;
        }
        if self.compact_sub_entry {
            if !self.proves_compact_sub_clock(fd, reads, clock) {
                return false;
            }
        } else if publishes_cells || samples_ff {
            // Only these complete guarded OF shapes can be crossed by
            // deferred DATA writeback. A stop must precede their publication.
            if !(packed || matches!(reads, 1 | 2)) || self.query.is_none() || self.store.is_some()
                || clock_op.num_input() != 3 || !pcode_size(fd, clock_op.get_in(1), 1)
                || clock_op.get_out().is_some()
                || !cell_writes.clone().all(|cell| (packed || preceding_op(fd, cell, clock))
                    && self.reads.iter().flatten().all(|&(_, load)| preceding_op(fd, load, cell))) {
                return false;
            }
            if packed {
                if !self.operand_cells[..3].iter().any(Option::is_some) { return false; }
            } else if pcode_constant(fd, clock_op.get_in(2), 0x0078) {
                if !pcode_size(fd, clock_op.get_in(2), 2) || samples_ff || cell_reads.clone().next().is_some()
                    || self.alu1_result.is_some() || self.io_result.is_some()
                    || !self.operand_cells.iter().all(Option::is_some) {
                    return false;
                }
            } else if pcode_constant(fd, clock_op.get_in(2), 0x0438) {
                if !pcode_size(fd, clock_op.get_in(2), 2) || self.alu1_reused_result.is_some()
                    || self.io_operand.is_some() || self.io_result.is_some() {
                    return false;
                }
                let [Some(left), Some(right), None, None] = self.operand_cells else { return false };
                let (Some(mask), Some(result)) = (self.alu1_mask, self.alu1_result) else { return false };
                if ![left, right, mask].into_iter().all(|op| preceding_op(fd, op, result))
                    || !self.reads.iter().flatten().all(|&(_, load)| preceding_op(fd, load, mask)) {
                    return false;
                }
                if reads == 2 {
                    let (Some(fetch), [Some(first), Some(second)], Some(visibility)) =
                        (self.ff_fetch, self.ff_captures, self.ff_visibility) else { return false };
                    if !preceding_op(fd, self.query.unwrap(), fetch)
                        || !self.reads.iter().flatten().all(|&(mark, _)| preceding_op(fd, fetch, mark))
                        || ![first, second].into_iter().all(|capture| preceding_op(fd, result, capture)
                            && preceding_op(fd, capture, clock))
                        || !preceding_op(fd, clock, visibility)
                        || (visibility != tail && !preceding_op(fd, visibility, tail)) {
                        return false;
                    }
                } else if samples_ff {
                    return false;
                }
            } else if pcode_constant(fd, clock_op.get_in(2), 0x34438) {
                let [Some(left), Some(right), mask, None] = self.operand_cells else { return false };
                let capture = self.alu1_result.or(self.alu1_reused_result);
                let Some(capture) = capture else { return false };
                if !pcode_size(fd, clock_op.get_in(2), 4) || reads != 1
                    || self.alu1_result.is_some() == self.alu1_reused_result.is_some()
                    || self.alu1_mask.is_some() == mask.is_some()
                    || self.ff_fetch.is_some()
                    || ![Some(left), Some(right), mask, self.alu1_mask].into_iter().flatten()
                        .all(|sample| preceding_op(fd, sample, capture))
                    || !cell_reads.clone().all(|read| preceding_op(fd, read, clock)
                        && self.reads.iter().flatten().all(|&(_, load)| preceding_op(fd, load, read))) {
                    return false;
                }
                if let Some(mask) = mask {
                    let op = fd.obank().get(mask).unwrap();
                    if !pcode_constant(fd, op.get_in(2), 0x4038) { return false; }
                }
                if self.io_result.is_some_and(|io| !preceding_op(fd, capture, io))
                    || self.io_operand.is_some_and(|io| !preceding_op(fd, io, left)) {
                    return false;
                }
                if samples_ff {
                    let ([Some(first), Some(second)], Some(visibility)) =
                        (self.ff_captures, self.ff_visibility) else { return false };
                    if ![first, second].into_iter().all(|ff| preceding_op(fd, capture, ff)
                        && preceding_op(fd, ff, clock))
                        || !preceding_op(fd, clock, visibility)
                        || (visibility != tail && !preceding_op(fd, visibility, tail)) {
                        return false;
                    }
                }
            } else {
                return false;
            }
        }
        let mut pure_guard = false;
        let mut mixed_guard = false;
        for &fault in self.faults.iter().flatten() {
            let block = fd.obank().get(fault).unwrap().get_parent().unwrap();
            let edges = fd.bblocks_ref().block(block);
            if fd.bb_op_head(block) != Some(fault) || edges.size_out() != 1 || edges.get_out(0) != block
                || fault_follows(fd, fault,
                    self.reads.iter().flatten().map(|&(_, load)| load).chain(self.store)
                        .chain(cell_writes.clone()).chain(cell_reads.clone()).chain(ff_stages.clone())) {
                return false;
            }
            let seen = if self.query.is_some_and(|query| preceding_op(fd, query, fault)) {
                &mut mixed_guard
            } else {
                // The pure-read stop must be reachable before, never after,
                // the separate mixed guard that consumes the query.
                if self.query.is_some_and(|query| fault_follows(fd, fault, std::iter::once(query))) {
                    return false;
                }
                &mut pure_guard
            };
            if std::mem::replace(seen, true) { return false; }
        }
        (reads >= 2) == pure_guard && self.query.is_some() == mixed_guard
            && (self.query.is_none() || reads != 0)
            && self.reads.iter().flatten().all(|&(mark, load)| {
                (self.compact_sub_entry || packed || preceding_op(fd, load, clock))
                    && self.query.is_none_or(|query| preceding_op(fd, query, mark))
            })
    }

    fn proves_compact_sub_clock(&self, fd: &Funcdata, reads: usize, clock: OpId) -> bool {
        let [Some(left), None, Some(mask), None] = self.operand_cells else { return false };
        let (Some(query), Some(result), Some(retained), Some(store)) =
            (self.query, self.alu1_result, self.alu1_retained_right, self.store) else { return false };
        let clock = fd.obank().get(clock).unwrap();
        if clock.num_input() != 3 || !pcode_size(fd, clock.get_in(1), 1)
            || !pcode_constant(fd, clock.get_in(2), 0) || !pcode_size(fd, clock.get_in(2), 2)
            || clock.get_out().is_some()
            || self.alu1_mask.is_some() || self.alu1_reused_result.is_some()
            || self.io_operand.is_some() || self.io_result.is_some()
            || self.ff_fetch.is_some() || self.ff_visibility.is_some() || self.ff_captures.iter().any(Option::is_some)
            || self.address_admission.is_some_and(|op| !preceding_op(fd, op, query))
            || !self.reads.iter().flatten().all(|&(_, load)| preceding_op(fd, load, left)
                && preceding_op(fd, load, mask)) {
            return false;
        }
        let mask_op = fd.obank().get(mask).unwrap();
        reads == 1 && pcode_constant(fd, mask_op.get_in(2), 0x4f3f)
            && preceding_op(fd, left, retained) && preceding_op(fd, mask, retained)
            && preceding_op(fd, retained, result) && preceding_op(fd, result, store)
    }
}

impl DataWindow {
    fn lower(self, fd: &mut Funcdata) -> KunaResult<()> {
        for (query, has_store) in self.queries {
            if !has_store {
                let zero = fd.new_constant(4, 0);
                fd.op_set_input(query, zero, 0)?;
                fd.op_set_opcode(query, type_op_for(OpCode::CPUI_COPY));
            }
        }
        for (store, drain, query) in self.moves {
            let addr = capture_data_word(fd, store, 1)?;
            let value = capture_data_word(fd, store, 2)?;
            fd.op_set_input(store, addr, 1)?;
            fd.op_set_input(store, value, 2)?;
            if let Some(query) = query {
                let address = fd.vbank().get(addr).unwrap();
                let tagged = if address.is_constant() {
                    fd.new_constant(4, 0x10000 | address.get_offset())
                } else {
                    let at = address_of(fd, store).clone();
                    let extend = fd.new_op(1, at.clone());
                    fd.op_set_opcode(extend, type_op_for(OpCode::CPUI_INT_ZEXT));
                    fd.op_set_input(extend, addr, 0)?;
                    let raw = fd.new_unique_out(4, extend)?;
                    fd.op_insert_before(extend, store);
                    let tag = fd.new_op(2, at);
                    let valid = fd.new_constant(4, 0x10000);
                    fd.op_set_opcode(tag, type_op_for(OpCode::CPUI_INT_OR));
                    fd.op_set_input(tag, raw, 0)?;
                    fd.op_set_input(tag, valid, 1)?;
                    let tagged = fd.new_unique_out(4, tag)?;
                    fd.op_insert_before(tag, store);
                    tagged
                };
                fd.op_set_input(query, tagged, 0)?;
                fd.op_set_opcode(query, type_op_for(OpCode::CPUI_COPY));
            }
            // The guarded LOADs now run before publication. The common clock
            // is unreachable on a physical port stop, so it suppresses WB too.
            fd.op_uninsert(store);
            fd.op_insert_before(store, drain);
        }
        Ok(())
    }
}

fn capture_data_word(fd: &mut Funcdata, before: OpId, slot: i32) -> KunaResult<VarnodeId> {
    let value = fd.obank().get(before).unwrap().get_in(slot).unwrap();
    if fd.vbank().get(value).unwrap().is_constant() { return Ok(value); }
    // Free inputs belong to one operation until heritage. Move the use into
    // the capture first; only the capture's written output can be shared.
    fd.op_unset_input(before, slot);
    let copy = fd.new_op(1, address_of(fd, before).clone());
    fd.op_set_opcode(copy, type_op_for(OpCode::CPUI_COPY));
    fd.op_set_input(copy, value, 0)?;
    let out = fd.new_unique_out(2, copy)?;
    fd.op_insert_before(copy, before);
    Ok(out)
}
