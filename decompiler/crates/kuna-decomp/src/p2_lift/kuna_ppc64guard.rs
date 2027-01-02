//! GCC can compare only the low word of an unsigned argument, then
//! scale the whole register. As in the reference walk, infer the ABI
//! extension only for an inline table of signed word displacements.

use std::rc::Rc;

use kuna_base::address::{Address, RangeList};
use kuna_num::opcodes::OpCode;


use super::kuna_emulatefunction::EmulateFunction;
use crate::block::{block_get_start, BlockKind};
use crate::context::{OpId, VarnodeId};
use crate::database::TranslateAccess;
use crate::dtype::type_metatype;
use crate::fspec::FuncProto;
use crate::funcdata::Funcdata;
use crate::jumptable::GuardRecord;

/// The recovery clone has a fresh prototype. Consult the declaration
/// at the original entry as well, using storage in either byte order.
fn permits_word(proto: &FuncProto, reg: &Address) -> bool {
    if !proto.has_store() {
        return !proto.is_input_locked();
    }
    for p in (0..proto.num_params()).filter_map(|i| proto.get_param(i)) {
        if !p.is_type_locked() || !crate::kuna_entryreads::overlaps(&[(p.get_address(), p.get_size())], reg, 8) {
            continue;
        }
        return p.get_size() == 4
            && reg.justified_contain(8, &p.get_address(), 4, false) == 0
            && p.get_type()
                .is_some_and(|t| matches!(t.get_metatype(), type_metatype::TYPE_UINT | type_metatype::TYPE_INT));
    }
    !proto.is_input_locked()
}

/// Match table + sext32(load(table + 4 * arg)). Match the same SSA
/// input in the guard, even when a register copy intervenes.
fn selector(
    fd: &Funcdata, jump: OpId, table: u64, slot: Option<(VarnodeId, u64)>,
) -> Option<VarnodeId> {
    let def = |vn| fd.obank().get(fd.vbank().get(vn)?.get_def()?);
    let add = def(fd.obank().get(jump)?.get_in(0)?)?;
    if add.code() != OpCode::CPUI_INT_ADD {
        return None;
    }
    let (a, b) = (add.get_in(0)?, add.get_in(1)?);
    let is_base = |id| match slot {
        Some(expected) => (id, table) == expected,
        None => fd.vbank().get(id).is_some_and(|v| v.is_constant() && v.get_offset() == table),
    };
    let ext = def(if is_base(b) { a } else if is_base(a) { b } else { return None })?;
    if ext.code() != OpCode::CPUI_INT_SEXT {
        return None;
    }
    let word = fd.vbank().get(ext.get_in(0)?)?;
    let load = word.get_def()?;
    if word.get_size() != 4 || fd.obank().get(load)?.code() != OpCode::CPUI_LOAD {
        return None;
    }
    let (start, stride, index) = super::kuna_switchextent::table_read_with_base(fd, load, slot)?;
    // The partial lift can still represent mr as or rD,rS,rS.
    let index = match def(index) {
        Some(op) if op.code() == OpCode::CPUI_INT_OR && op.get_in(0)? == op.get_in(1)? => op.get_in(0)?,
        _ => index,
    };
    let arg = fd.vbank().get(index)?;
    if start != table || stride != 4 || !arg.is_input() || arg.get_size() != 8 {
        return None;
    }
    Some(index)
}

fn argument(fd: &Funcdata, index: VarnodeId) -> Option<VarnodeId> {
    let arg = fd.vbank().get(index)?;
    if !permits_word(fd.get_func_proto(), arg.get_addr())
        || fd
            .get_arch()
            .query_callee_proto(fd.get_address())
            .is_some_and(|p| !permits_word(&p, arg.get_addr()))
    {
        return None;
    }
    let name = fd.get_arch().get_register_name(arg.get_space(), arg.get_offset(), 8);
    matches!(name.as_str(), "r3" | "r4" | "r5" | "r6" | "r7" | "r8" | "r9" | "r10").then_some(index)
}

/// Constant folding loses the difference between a TOC-relative
/// address and a literal equal to the table at link time. For the
/// medium model, follow the base register from r2 to lwax and add.
/// Accept independent index shifts and frame setup in either order.
fn toc_base(fd: &Funcdata, first: u64, table: u64, global: bool, slot: Option<u64>) -> Option<()> {
    let home = fd.get_address();
    let space = home.get_space()?;
    let word = |at| fd.get_arch().get_load_image_value(&Address::new(Rc::clone(space), at), 4).ok().map(|w| w as u32);
    if global {
        let start = home.get_offset();
        if word(start)? >> 16 != 0x3c4c || word(start.checked_add(4)?)? >> 16 != 0x3842 {
            return None;
        }
    }
    if slot.is_some() && word(table.checked_sub(4)?)? != 0x4e80_0420 { return None; } // bctr
    let load = table.checked_sub(16)?;
    if first < home.get_offset() || !(4..=128).contains(&load.checked_sub(first)?) {
        return None;
    }
    let rt = |w: u32| (w >> 21 & 31) as usize;
    let ra = |w: u32| (w >> 16 & 31) as usize;
    let rb = |w: u32| (w >> 11 & 31) as usize;
    let mut relative = [false; 32];
    relative[2] = slot.is_none();
    for at in (first..load).step_by(4) {
        let w = word(at)?;
        match w >> 26 {
            58 if ra(w) == 2 && w & 3 == 0 => {
                if rt(w) == 2 || !fd.get_arch().loader.as_ref()?.try_borrow().ok()?
                    .ppc64_switch_base(slot?, w as i16, table)
                {
                    return None;
                }
                relative[rt(w)] = true;
            }
            14 | 15 if slot.is_none() => relative[rt(w)] = ra(w) != 0 && relative[ra(w)], // addi, addis
            30 if ra(w) != 2 => relative[ra(w)] = false, // scale the selector
            31 if ra(w) != 2 && w & 0x7ff == 0x378 && rt(w) == rb(w) => relative[ra(w)] = relative[rt(w)], // mr
            31 if rt(w) != 2 && w & 0xfc1f_ffff == 0x7c08_02a6 => relative[rt(w)] = false, // mflr
            62 if w & 3 == 0 => {} // std
            62 if ra(w) != 2 && w & 3 == 1 => relative[ra(w)] = false, // stdu
            _ if w == 0x6000_0000 => {}
            _ => return None,
        }
    }
    let read = word(load)?;
    let add = word(load + 4)?;
    if read & 0xfc00_07ff != 0x7c00_02aa || add & 0xfc00_07ff != 0x7c00_0214 {
        return None;
    }
    let base = [ra(read), rb(read)].into_iter().find(|&r| r != 0 && relative[r] && r != rt(read))?;
    ((ra(add) == base && rb(add) == rt(read)) || (rb(add) == base && ra(add) == rt(read))).then_some(())
}

fn valid_rows(fd: &Funcdata, table: u64, count: u64) -> Option<()> {
    let arch = fd.get_arch();
    let home = fd.get_address();
    let space = home.get_space()?;
    let end = table.checked_add(4 * count)?;
    let next = arch.function_entry_after(home);
    let mut emul = EmulateFunction::new(fd);
    emul.set_readonly_image_required(true);
    let mut last = end;
    for i in 0..count {
        let delta = emul.get_load_image_value(space, table + i * 4, 4).ok()? as i32;
        let dest = table.checked_add_signed(i64::from(delta))?;
        if dest < end || dest % 4 != 0 || next.is_some_and(|limit| dest >= limit) {
            return None;
        }
        last = last.max(dest);
    }
    // All destinations follow the inline table. Only the greatest can
    // extend the span, so walk the section list just once.
    let stop = last.checked_add(4)?;
    if !arch.loader.as_ref()?.try_borrow().ok()?.ppc64_switch_code(home.get_offset(), stop) {
        return None;
    }
    arch.in_section_of(home, &Address::new(Rc::clone(space), stop - 1)).then_some(())
}

/// Both additions must use the same unwritten RAM input. Check the
/// actual entry and ld through r2 as well as the relocated image word.
/// A full-width comparison needs no argument-width inference.
pub(super) fn slot_base(fd: &Funcdata, jump: OpId) -> Option<((VarnodeId, u64), Rc<RangeList>)> {
    let op = fd.obank().get(jump)?;
    if op.code() != OpCode::CPUI_BRANCHIND { return None; }
    let table = op.get_addr().get_offset().checked_add(4)?;
    let add = fd.obank().get(fd.vbank().get(op.get_in(0)?)?.get_def()?)?;
    let base = [add.get_in(0)?, add.get_in(1)?].into_iter()
        .find(|&vn| fd.vbank().get(vn).is_some_and(|v| v.is_input()))?;
    let v = fd.vbank().get(base)?;
    let home = fd.get_address();
    let space = home.get_space()?;
    if !v.is_input() || v.is_volatile() || v.get_size() != 8 || v.get_space().get_index() != space.get_index() {
        return None;
    }
    let slot = (base, table);
    let index = selector(fd, jump, table, Some(slot))?;
    let blocks = fd.bblocks_ref();
    let block = op.get_parent()?;
    let setup = blocks.block(block);
    if setup.size_in() != 1 || blocks.block(setup.get_in(0)).size_in() != 0 { return None; }
    let first = block_get_start(&blocks.arena, block).get_offset();
    let cmp_at = first.checked_sub(8)?;
    let offset = cmp_at.checked_sub(home.get_offset())?;
    if !matches!(offset, 0 | 8) { return None; }
    let word = |at| fd.get_arch().get_load_image_value(&Address::new(Rc::clone(space), at), 4).ok().map(|w| w as u32);
    let cmp = word(cmp_at)?;
    let bgt = word(cmp_at + 4)?;
    if cmp >> 26 != 10 || bgt & 0xff83_0003 != 0x4181_0000 || (cmp >> 23 & 7) != (bgt >> 18 & 7) {
        return None;
    }
    let arg = fd.vbank().get(index)?;
    let name = fd.get_arch().get_register_name(arg.get_space(), arg.get_offset(), 8);
    if name != format!("r{}", cmp >> 16 & 31) { return None; }
    let count = u64::from(cmp & 0xffff) + 1;
    if count < 2 || (cmp_at + 4).checked_add_signed(i64::from(bgt as i16))? < table.checked_add(4 * count)? {
        return None;
    }
    toc_base(fd, first, table, offset == 8, Some(v.get_offset()))?;
    valid_rows(fd, table, count)?;
    Some((slot, covered_blocks(fd, jump)?))
}

/// A later edge into the guard or setup can invalidate either the
/// argument width or r2, including on a full-width comparison.
fn covered_blocks(fd: &Funcdata, jump: OpId) -> Option<Rc<RangeList>> {
    let blocks = fd.bblocks_ref();
    let block = fd.obank().get(jump)?.get_parent()?;
    let mut covered = RangeList::default();
    for id in [blocks.block(block).get_in(0), block] {
        let BlockKind::Basic(block) = blocks.arena[id].kind() else { return None };
        covered.merge(&block.cover);
    }
    Some(Rc::new(covered))
}

pub(super) fn argument_guard(
    fd: &Funcdata, jump: OpId, guards: &[GuardRecord], limit: u64,
    slot: Option<(VarnodeId, u64)>,
) -> Option<(GuardRecord, Rc<RangeList>)> {
    let [_, guard] = guards else { return None };
    let range = guard.get_range();
    if guard.is_unrolled()
        || range.get_min() != 0
        || range.get_step() != 1
        || !(2..=limit).contains(&range.get_size())
    {
        return None;
    }
    let read = guard.get_read_op()?;
    let check = fd.obank().get(read)?;
    if !matches!(check.code(), OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL) {
        return None;
    }
    let branch = guard.get_branch()?;
    let cmp = fd.obank().get(branch)?;
    let entry = fd.get_address().get_offset();
    let blocks = fd.bblocks_ref();
    let jump_block = fd.obank().get(jump)?.get_parent()?;
    let setup = blocks.block(jump_block);
    let entry_block = cmp.get_parent()?;
    if blocks.block(entry_block).size_in() != 0 || setup.size_in() != 1 || setup.get_in(0) != entry_block {
        return None;
    }
    // The ELFv2 global entry can set up r2 in two instructions.
    let offset = cmp.get_addr().get_offset().checked_sub(entry)?;
    if !matches!(offset, 4 | 12) {
        return None;
    }
    let low = fd.vbank().get(guard.get_vn())?;
    if low.get_size() != 8 {
        return None;
    }
    let mask = fd.obank().get(low.get_def()?)?;
    if mask.code() != OpCode::CPUI_INT_AND {
        return None;
    }
    let bits = fd.vbank().get(mask.get_in(1)?)?;
    if !bits.is_constant() || bits.get_offset() != 0xffff_ffff {
        return None;
    }
    let table = fd.obank().get(jump)?.get_addr().get_offset().checked_add(4)?;
    let index = argument(fd, selector(fd, jump, table, slot)?)?;
    if mask.get_in(0)? != index {
        return None;
    }
    if slot.is_none() {
        toc_base(fd, block_get_start(&blocks.arena, jump_block).get_offset(), table, offset == 12, None)?;
        valid_rows(fd, table, range.get_size())?;
    }
    let record = GuardRecord::new(
        fd,
        branch,
        read,
        guard.get_path(),
        range.clone(),
        index,
        false,
    );
    Some((record, covered_blocks(fd, jump)?))
}
