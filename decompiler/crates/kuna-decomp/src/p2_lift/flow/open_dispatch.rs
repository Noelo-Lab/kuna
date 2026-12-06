//! Raw control flow for a dispatch whose recovered cases leave an indirect exit.
use super::{FlowEnvironment, FlowInfo};
use crate::context::OpId;
use crate::jumptable::RecoveryMode;
use crate::kuna_returnbranch::Bypass;
use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use std::collections::BTreeSet;

impl<E: FlowEnvironment> FlowInfo<'_, E> {
    /// Entries into the dispatch block after its incoming range check. An edge
    /// can change the base or index before the load, or the target after it.
    pub(super) fn table_load_suffix(&self, jump: OpId) -> Option<Vec<(OpId, bool)>> {
        let bank = self.data.obank();
        let storage = |vn| {
            let value = self.data.vbank().get(vn)?;
            Some((value.get_space().get_index(), value.get_offset(), value.get_offset() + value.get_size() as u64))
        };
        let overlaps = |a: &(i32, u64, u64), b: &(i32, u64, u64)| a.0 == b.0 && a.1 < b.2 && b.1 < a.2;
        let covers = |outer: &(i32, u64, u64), inner: &(i32, u64, u64)| {
            outer.0 == inner.0 && outer.1 <= inner.1 && inner.2 <= outer.2
        };
        let branch = bank.get(jump)?;
        let mut needed = vec![storage(branch.get_in(0)?)?];
        let mut entries = Vec::new();
        let mut cursor = jump;
        let mut found_load = false;
        loop {
            let op = bank.get(cursor)?;
            if cursor != jump && (op.is_branch() || op.is_call()) {
                return found_load.then_some(entries);
            }
            if let Some(out) = op.get_out() {
                let out = storage(out)?;
                if !found_load && needed.iter().any(|need| overlaps(need, &out)) {
                    needed.retain(|need| !covers(&out, need));
                    match op.code() {
                        OpCode::CPUI_LOAD => found_load = true,
                        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_SEXT
                        | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB
                        | OpCode::CPUI_INT_AND | OpCode::CPUI_INT_LEFT | OpCode::CPUI_SUBPIECE => {
                            for slot in 0..op.num_input() {
                                let input = op.get_in(slot)?;
                                if !self.data.vbank().get(input)?.is_constant() {
                                    needed.push(storage(input)?);
                                }
                            }
                        }
                        _ => return None,
                    }
                }
            }
            if op.is_instruction_start() {
                entries.push((cursor, found_load));
            }
            if op.is_block_start() {
                return found_load.then_some(entries);
            }
            let Some(prev) = bank.dead_prev(cursor) else { return found_load.then_some(entries) };
            cursor = prev;
        }
    }

    /// What the edge `from` -> `entry` brings to the loaded table of `jump`:
    /// see [`crate::kuna_returnbranch::classify_indexed_edge`]. A conditional
    /// edge counts only the values that take it.
    pub(super) fn classify_bypass(
        &self, from: OpId, entry: OpId, jump: OpId, idx: usize, budget: &mut usize,
    ) -> Bypass {
        let Some(branch) = self.data.obank().get(from) else { return Bypass::Unknown };
        let taken = if branch.code() == OpCode::CPUI_CBRANCH {
            let Some(dest) = branch.get_in(0).and_then(|vn| self.data.vbank().get(vn)) else {
                return Bypass::Unknown;
            };
            if dest.is_constant() {
                return Bypass::Unknown;
            }
            let to_dest = self.target(dest.get_addr()).ok() == Some(entry);
            let to_fall = self.fallthru_op(from) == Some(entry);
            match (to_dest, to_fall) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                _ => return Bypass::Unknown,
            }
        } else {
            None
        };
        let table = self.data.get_jump_table(idx as i32);
        let stub = table.kuna_return_default();
        let align = self.data.get_arch().funcptr_align;
        let known = |target: u64| {
            table.address_table().iter().any(|dest| {
                Some(dest) != stub
                    && crate::kuna_constselectjump::target_offset(target, dest.get_space().unwrap().get_word_size(), align)
                        == dest.get_offset()
            })
        };
        crate::kuna_returnbranch::classify_indexed_edge(
            &self.data, from, jump, entry, taken, |index| self.env.is_isa_mode_switch(index),
            |loads| table.kuna_reads_recovered_rows(&self.data, loads), known, budget,
        )
    }

    /// Compare the architectural sample with the saved PCs written by the entry
    /// prefix. An external, changed or otherwise unproved PC remains a transfer.
    pub(super) fn follow_saved_pcs(&mut self, op: OpId, values: [Option<u64>; 2]) -> KunaResult<()> {
        let site = self.data.obank().get(op).expect("exception return").get_addr().clone();
        let space = site.get_space().expect("return address space");
        let mut targets = BTreeSet::new();
        for value in values.into_iter().flatten() {
            let offset = value & space.get_highest();
            let canonical = if space.get_addr_size() == 4 { offset as i32 as i64 as u64 } else { offset };
            if value & 3 != 0 || value != canonical {
                continue;
            }
            let dest = Address::new(space.clone(), offset);
            let arch = self.data.get_arch();
            let entry = self.data.get_address();
            if dest < self.baddr || self.eaddr < dest
                || !self.is_inside_declared_extent(&dest)
                    && (dest < *entry || site.get_offset().abs_diff(offset) > 0xffff
                        || (dest != *entry && self.env.query_call(&dest).is_some()))
            {
                continue;
            }
            let Some(size) = self.env.octeon_resume_span(&dest) else { continue };
            let Some(last) = offset.checked_add(u64::from(size) - 1) else { continue };
            if last > self.eaddr.get_offset()
                || !self.is_inside_declared_extent(&dest)
                    && arch.function_entry_after(entry).is_some_and(|next| last >= next)
                || !self.mapped_resume_bytes(&dest, size)
            {
                continue;
            }
            if targets.insert((dest.clone(), value)) {
                self.new_address(op, &dest)?;
            }
        }
        self.emit_open_dispatch(op, targets, None)
    }

    fn mapped_resume_bytes(&self, dest: &Address, size: u32) -> bool {
        use kuna_sleigh::loadimage::{section_flags, LoadImageSection};
        let offset = dest.get_offset();
        if size == 0 || offset.checked_add(u64::from(size - 1)).is_none_or(|end| end > dest.get_space().unwrap().get_highest()) {
            return false;
        }
        let Some(loader) = self.data.get_arch().loader.as_ref() else { return false };
        let Ok(mut image) = loader.try_borrow_mut() else { return false };
        let supplied = image.supplied_bytes(dest, size);
        if supplied == Some(false) { return false; }

        // Track coverage byte by byte. A section can start in the middle of
        // a word, and different sections can describe an instruction and its slot.
        let mut section_code = vec![None; size as usize];
        let executable = |flags| flags & section_flags::CODE != 0
            && flags & (section_flags::UNALLOC | section_flags::NOLOAD) == 0;
        let covers = |at: u64, start: u64, len: u64| at.checked_sub(start).is_some_and(|n| n < len);
        image.open_section_info();
        let mut section = LoadImageSection::default();
        loop {
            let more = image.get_next_section(&mut section);
            if section.size > 0 && section.flags & section_flags::UNALLOC == 0 {
                for (i, code) in section_code.iter_mut().enumerate() {
                    if covers(offset + i as u64, section.address.get_offset(), section.size) {
                        *code = Some(code.unwrap_or(true) && executable(section.flags));
                    }
                }
            }
            if !more { break; }
        }
        image.close_section_info();
        let segments = image.get_segments();
        if !section_code.iter().enumerate().all(|(i, code)| {
            let at = offset + i as u64;
            if let Some(flags) = image.backing_segment_flags(at) {
                return executable(flags) && code.unwrap_or(true);
            }
            code.unwrap_or_else(|| segments.is_empty() || segments.iter().any(|&(start, len, flags)| {
                covers(at, start, len) && executable(flags)
            }))
        }) {
            return false;
        }
        if let Some(mapped) = supplied { return mapped; }
        let window = image.read_window();
        let mut byte = [0];
        let mapped = (0..size).all(|i| image.load_fill(&mut byte, &(dest + i64::from(i))).is_ok());
        if let Some(saved) = window { image.restore_read_window(saved); }
        mapped
    }

    /// A re-entered selector with unproved values still transfers on those paths.
    /// Compare the actual branch operand with the destinations already followed
    /// before applying the ordinary indirect-call fallback.
    pub(super) fn open_dispatch(&mut self, op: OpId, idx: usize) -> KunaResult<()> {
        let table = self.data.get_jump_table(idx as i32);
        let targets: BTreeSet<_> = table
            .address_table()
            .iter()
            .filter(|addr| Some(*addr) != table.kuna_return_default())
            .map(|dest| {
                let offset = AddrSpace::byte_to_address(dest.get_offset(), dest.get_space().unwrap().get_word_size());
                (dest.clone(), offset)
            })
            .collect();
        let mask = table.kuna_target_encoding();
        self.data.remove_jump_table(idx);
        self.emit_open_dispatch(op, targets, mask)
    }

    fn emit_open_dispatch(
        &mut self, op: OpId, targets: BTreeSet<(Address, u64)>, mask: Option<(i32, u64)>,
    ) -> KunaResult<()> {
        let site = self.data.obank().get(op).expect("open dispatch").get_addr().clone();
        self.data.op_set_opcode_code(op, OpCode::CPUI_COPY);
        let input = self.data.obank().get(op).unwrap().get_in(0).unwrap();
        let size = self.data.vbank().get(input).unwrap().get_size();
        let selector = self.data.new_unique_out(size, op)?;
        let storage = self.data.vbank().get(selector).unwrap().get_addr().clone();
        let mut prev = op;
        if self.data.get_arch().indirect_return_addr.is_some()
            || self.data.get_arch().default_return_addr.is_some()
        {
            let guard = self.data.new_op(2, site.clone());
            self.data.op_set_opcode_code(guard, OpCode::CPUI_CBRANCH);
            let unproved = self.data.new_constant(1, 0);
            self.data.op_set_input(guard, unproved, 1)?;
            let ret = self.artificial_halt(&site, 0)?;
            let delta = self
                .data
                .obank()
                .get(ret)
                .unwrap()
                .get_time()
                .wrapping_sub(self.data.obank().get(guard).unwrap().get_time());
            let target = self.data.new_constant(4, delta as u64);
            self.data.op_set_input(guard, target, 0)?;
            self.data.op_dead_insert_after(guard, op);
            self.op_mark_start_basic(ret);
            self.op_mark_start_instruction(ret);
            self.data
                .open_dispatch_returns
                .push(crate::p2_lift::kuna_opendispatch::ReturnGuard {
                    selector: op,
                    branch: guard,
                    mask,
                });
            prev = guard;
        }
        for (dest, offset) in targets {
            let cmp = self.data.new_op(2, site.clone());
            self.data.op_set_opcode_code(cmp, OpCode::CPUI_INT_EQUAL);
            let value = self.data.new_varnode(size, &storage, None);
            self.data.op_set_input(cmp, value, 0)?;
            let constant = self.data.new_constant(size, offset);
            self.data.op_set_input(cmp, constant, 1)?;
            let matches = self.data.new_unique_out(1, cmp)?;
            let cond_addr = self.data.vbank().get(matches).unwrap().get_addr().clone();
            let branch = self.data.new_op(2, site.clone());
            self.data.op_set_opcode_code(branch, OpCode::CPUI_CBRANCH);
            let target = self.data.new_code_ref(&dest);
            self.data.op_set_input(branch, target, 0)?;
            let cond = self.data.new_varnode(1, &cond_addr, None);
            self.data.op_set_input(branch, cond, 1)?;
            self.data.op_dead_insert_after(cmp, prev);
            self.data.op_dead_insert_after(branch, cmp);
            if prev != op {
                self.op_mark_start_basic(cmp);
            }
            prev = branch;
        }
        let fallback = self.data.new_op(1, site);
        let value = self.data.new_varnode(size, &storage, None);
        self.data.op_set_input(fallback, value, 0)?;
        self.data.op_dead_insert_after(fallback, prev);
        self.op_mark_start_basic(fallback);
        self.truncate_indirect_jump(fallback, RecoveryMode::FailNormal)
    }
}
