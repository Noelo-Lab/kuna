//! Bit-piece, extension and stack-variable simplification rules.
//! Port of `decompiler/cpp/ruleaction.cc` lines 4293-5526.
//!
//! Registration retains upstream definition order. Opcode changes use canonical
//! TypeOp metadata. Output allocation and reassignment use Funcdata's shared
//! bookkeeping. Remaining architecture-dependent limitations are documented at
//! their call sites.

use kuna_base::address::{calc_mask, leastsigbit_set, sign_extend_sized, Address, SeqNum};
use kuna_base::types::{int4, uintb, Wrap};
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

use crate::action::{ActionGroupList, Rule, RuleSpec};
use crate::funcdata::Funcdata;
use crate::context::{OpId, VarnodeId};

// =============================================================================
// Local opcode helper
// =============================================================================

/// `data.opSetOpcode(op, opc)` — resolves the [`OpCode`] to a [`TypeOp`] and
/// hands it to the bank (C++ `obank.changeOpcode(op, glb->inst[opc])`).
///
/// Resolves through the canonical `type_op_info` table so the op carries its real
/// `opflags` (the eval-type bit in particular).  An op set with a flag-less
/// `TypeOp` reports `getEvalType()==0`, so `PcodeOp::collapse` /
/// `RuleCollapseConstants` cannot fold it: a SUBPIECE this rule (`RuleSubCommute`)
/// pushes earlier then stays as an unfolded `SUB(const,0)`, surfacing as a
/// redundant `value & SUB(0xffffffff,0)` mask in the rendered C.
fn set_opcode(data: &mut Funcdata, op: OpId, opc: OpCode) {
    data.op_set_opcode(op, crate::typeop::type_op_for(opc));
}

// --- terse Varnode/op read helpers (the C++ `op->getIn(i)->...` chains) -------

/// `op->getIn(slot)` (panics on a null operand, as the C++ deref would be UB).
fn in_vn(data: &Funcdata, op: OpId, slot: int4) -> VarnodeId {
    data.obank().get(op).expect("in_vn: stale op").get_in(slot).expect("in_vn: null operand")
}

/// `op->getOut()` (panics if `op` has no output).
fn out_vn(data: &Funcdata, op: OpId) -> VarnodeId {
    data.obank().get(op).expect("out_vn: stale op").get_out().expect("out_vn: no output")
}

/// `op->code()`.
fn code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).expect("code: stale op").code()
}

/// `vn->isWritten()`.
fn is_written(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("is_written: stale vn").is_written()
}

/// `vn->getDef()` (the C++ `getDef()` is only ever called on a written Varnode).
fn def_of(data: &Funcdata, vn: VarnodeId) -> OpId {
    data.vbank().get(vn).expect("def_of: stale vn").get_def().expect("def_of: not written")
}

/// `vn->isFree()`.
fn is_free(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("is_free: stale vn").is_free()
}

/// `vn->isConstant()`.
fn is_constant(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("is_constant: stale vn").is_constant()
}

/// `vn->getOffset()`.
fn offset_of(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).expect("offset_of: stale vn").get_offset()
}

/// `vn->getSize()`.
fn size_of(data: &Funcdata, vn: VarnodeId) -> int4 {
    data.vbank().get(vn).expect("size_of: stale vn").get_size()
}

/// `vn->getNZMask()`.
fn nzmask_of(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).expect("nzmask_of: stale vn").get_nz_mask()
}

/// `op->getAddr()`.
fn addr_of(data: &Funcdata, op: OpId) -> Address {
    data.obank().get(op).expect("addr_of: stale op").get_addr().clone()
}

/// `op->getSeqNum()`.
fn seqnum_of(data: &Funcdata, op: OpId) -> SeqNum {
    data.obank().get(op).expect("seqnum_of: stale op").get_seq_num().clone()
}

// =============================================================================
// RuleLoadVarnode  (ruleaction.cc:4293)
// =============================================================================

/// \brief Convert LOAD operations using a constant offset to COPY (C++
/// `RuleLoadVarnode`).
pub struct RuleLoadVarnode;

impl RuleLoadVarnode {
    pub fn new() -> RuleLoadVarnode {
        RuleLoadVarnode
    }

    /// C++ `RuleLoadVarnode::correctSpacebase` (`ruleaction.cc:4195`).
    ///
    /// Return the associated space if `vn` is an \e active spacebase that loads
    /// from the correct space `spc`.  The Varnode is either a spacebase-register
    /// input (the global is then `getSpaceBySpacebase`), or a \e constant pseudo
    /// spacebase (then `spc` itself).
    fn correct_spacebase(
        data: &Funcdata,
        vn: VarnodeId,
        spc: &Rc<kuna_base::space::AddrSpace>,
    ) -> Option<Rc<kuna_base::space::AddrSpace>> {
        let v = data.vbank().get(vn)?;
        if !v.is_spacebase() {
            return None;
        }
        if v.is_constant() {
            // We have a global pseudo spacebase: associate with load/stored space.
            return Some(Rc::clone(spc));
        }
        if !v.is_input() {
            return None;
        }
        let assoc = data
            .get_arch()
            .manage()
            .get_space_by_spacebase(v.get_addr(), v.get_size())?;
        // Loading off the right space?
        match assoc.get_contain() {
            Some(c) if c.get_index() == spc.get_index() => Some(assoc),
            _ => None,
        }
    }

    /// C++ `RuleLoadVarnode::vnSpacebase` (`ruleaction.cc:4216`).
    ///
    /// Check if `vn` is `spacebase + constant`; if so return the associated space
    /// and pass back the constant in the returned tuple's second slot.
    fn vn_spacebase(
        data: &Funcdata,
        vn: VarnodeId,
        spc: &Rc<kuna_base::space::AddrSpace>,
        depth: u32,
    ) -> Option<(Rc<kuna_base::space::AddrSpace>, uintb)> {
        if let Some(retspace) = RuleLoadVarnode::correct_spacebase(data, vn, spc) {
            return Some((retspace, 0));
        }
        if depth == 8 {
            return None;
        }
        let v = data.vbank().get(vn)?;
        if !v.is_written() {
            return None;
        }
        let op = v.get_def()?;
        if code(data, op) == OpCode::CPUI_INT_OR {
            let a = in_vn(data, op, 0);
            let b = in_vn(data, op, 1);
            let (base, constant) = if is_constant(data, b) {
                (a, offset_of(data, b))
            } else if is_constant(data, a) {
                (b, offset_of(data, a))
            } else {
                return None;
            };
            // Clang can address a word inside an aligned frame slot as
            // (spacebase + offset) | word_offset. It is addition only when
            // known-zero bits prove that no set bit can overlap.
            if data.vbank().get(base)?.get_nz_mask() & constant != 0 {
                return None;
            }
            let (space, offset) = Self::vn_spacebase(data, base, spc, depth + 1)?;
            let offset = space.wrap_offset(offset.wrapping_add(constant));
            return Some((space, offset));
        }
        if code(data, op) != OpCode::CPUI_INT_ADD {
            return None;
        }
        let vn1 = in_vn(data, op, 0);
        let vn2 = in_vn(data, op, 1);
        if let Some(retspace) = RuleLoadVarnode::correct_spacebase(data, vn1, spc) {
            if is_constant(data, vn2) {
                return Some((retspace, offset_of(data, vn2)));
            }
            return None;
        }
        if let Some(retspace) = RuleLoadVarnode::correct_spacebase(data, vn2, spc) {
            if is_constant(data, vn1) {
                return Some((retspace, offset_of(data, vn1)));
            }
        }
        None
    }

    /// C++ `RuleLoadVarnode::checkSpacebase` (`ruleaction.cc:4258`).
    ///
    /// Returns `Some((space, offoff))` if the LOAD/STORE `op` reads off a
    /// spacebase+constant (or a literal constant offset), else `None`.
    pub fn check_spacebase(data: &Funcdata, op: OpId) -> Option<(Rc<kuna_base::space::AddrSpace>, uintb)> {
        let offvn = in_vn(data, op, 1);
        let space_const = in_vn(data, op, 0);
        let loadspace = space_from_const(data, space_const)?;
        // Treat segmentop as part of load/store.
        let mut offvn = offvn;
        if is_written(data, offvn) && code(data, def_of(data, offvn)) == OpCode::CPUI_SEGMENTOP {
            let segdef = def_of(data, offvn);
            offvn = in_vn(data, segdef, 2);
            // If the segmentop inner is constant we are NOT looking for a
            // spacebase; defer to RuleSegmentOp / a fixed address (return None).
            if is_constant(data, offvn) {
                return None;
            }
        } else if is_constant(data, offvn) {
            // Check for a literal constant offset into `loadspace`.
            return Some((loadspace, offset_of(data, offvn)));
        }
        RuleLoadVarnode::vn_spacebase(data, offvn, &loadspace, 0)
    }
}

/// C++ `Varnode::getSpaceFromConst` (`varnode.hh:427`): decode the AddrSpace a
/// constant-space Varnode encodes.  The C++ stores the raw `AddrSpace *` pointer
/// in the offset; the Rust port (LOSS-015) stores the space's manager *index*,
/// resolved back here through the function's space manager.
fn space_from_const(data: &Funcdata, vn: VarnodeId) -> Option<Rc<kuna_base::space::AddrSpace>> {
    let idx = offset_of(data, vn);
    let manage = data.get_arch().manage();
    // The C++ `getSpaceFromConst` reinterprets the offset as a raw `AddrSpace *`;
    // here the offset is the manager index (LOSS-015).  A non-index value (e.g. a
    // hand-built fixture's plain constant) is out of range — reject it rather than
    // panic on the `baselist` bounds (the C++ would deref a bad pointer; the only
    // real caller decodes a genuine spaceid constant, always in range).
    if idx >= manage.num_spaces() as u64 {
        return None;
    }
    manage.get_space(idx as i32).map(Rc::clone)
}

impl Default for RuleLoadVarnode {
    fn default() -> Self {
        RuleLoadVarnode::new()
    }
}

impl Rule for RuleLoadVarnode {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_LOAD]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone` gates on `grouplist.contains(getGroup())`; RuleLoadVarnode
        // is registered with group "stackvars" (coreaction.cc:5939), not
        // "analysis".
        if !grouplist.contains("stackvars") {
            return None;
        }
        Some(Box::new(RuleLoadVarnode::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if crate::kuna_codespace::accesses(data, op) {
            return 0; // (kuna) C has no object there
        }
        let refvn = out_vn(data, op);
        let is_ph = data.vbank().get(refvn).is_some_and(|v| v.is_spacebase_placeholder());
        let (baseoff, offoff, delayed_call) = match Self::check_spacebase(data, op) {
            Some((space, offset)) => (space, offset, None),
            None if is_ph => {
                let Some((space, offset, index)) =
                    super::kuna_truncatedstack::placeholder_offset(data, op)
                else {
                    return 0;
                };
                (space, offset, Some(index))
            }
            None => return 0,
        };
        let size = size_of(data, refvn);
        let offoff = kuna_base::space::AddrSpace::address_to_byte(offoff, baseoff.get_word_size());
        // A read-only relocated pointer is the weak binding plus its addend,
        // not the synthetic display address stored in its pre-link bytes.
        let nullable = data.get_arch().nullable_relocations.get(&offoff)
            .filter(|_| data.get_address().get_space().is_some_and(|s| s.get_index() == baseoff.get_index()))
            .and_then(|records| records.iter().find(|r| r.pointer_size == size
                && matches!(r.operand, crate::kuna_nullable_reloc::Operand::DataPointer))).cloned();
        let offset = nullable.as_ref().map_or(offoff, |r| r.slot);
        let newvn = data.new_varnode_space_off(size, Rc::clone(&baseoff), offset);
        data.op_set_input(op, newvn, 0).expect("RuleLoadVarnode: opSetInput");
        if let Some(record) = nullable.filter(|r| r.addend != 0) {
            let addend = data.new_constant(size, record.addend as u64);
            data.op_set_input(op, addend, 1).expect("weak pointer addend");
            set_opcode(data, op, OpCode::CPUI_INT_ADD);
        } else {
            data.op_remove_input(op, 1);
            set_opcode(data, op, OpCode::CPUI_COPY);
        }
        // A synthetic stack-pointer placeholder reads no machine memory.
        if delayed_call.is_none() {
            crate::p3_dataflow::kuna_stackreadscope::mark_stack_read(data, op);
        }
        // C++ ruleaction.cc:4316-4324 — the spacebase-placeholder tail.  When the
        // converted COPY output is the stack-pointer placeholder the call set up,
        // clear the trigger and resolve the call's relative stack offset (the RSP
        // keystone's resolveSpacebaseRelative wire: required so `tryreg=true` yields
        // the proper stack offset and `&val` arg).
        if is_ph {
            // Clear the trigger
            if let Some(v) = data.vbank_mut().get_mut(refvn) {
                v.clear_spacebase_placeholder();
            }
            let call_index = delayed_call.or_else(|| {
                data.lone_descend(refvn).and_then(|call| data.get_call_specs_index(call))
            });
            if let Some(index) = call_index {
                let mut qlst = data.take_call_specs();
                let fc = &mut qlst[index as usize];
                // Freeing the placeholder normally ends input recovery. A shared
                // adjustment leaves real stack stores for later heritage passes,
                // so keep the model's original delay for this call.
                let delay = fc.active_input().get_max_pass();
                if fc.resolve_spacebase_relative(data, refvn).is_ok() && delayed_call.is_some() {
                    fc.get_active_input().set_max_pass(delay);
                }
                data.restore_call_specs(qlst);
            }
        }
        1
    }
}

// =============================================================================
// RuleStoreVarnode  (ruleaction.cc:4335)
// =============================================================================

/// \brief Convert STORE operations using a constant offset to COPY (C++
/// `RuleStoreVarnode`).  STUB(W4): shares `RuleLoadVarnode::checkSpacebase` and
/// `getScopeLocal()->markNotMapped`; see [`RuleLoadVarnode`]'s stub note.
pub struct RuleStoreVarnode;

impl RuleStoreVarnode {
    pub fn new() -> RuleStoreVarnode {
        RuleStoreVarnode
    }
}

impl Default for RuleStoreVarnode {
    fn default() -> Self {
        RuleStoreVarnode::new()
    }
}

impl Rule for RuleStoreVarnode {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_STORE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone` gates on `grouplist.contains(getGroup())`; RuleStoreVarnode
        // is registered with group "stackvars" (coreaction.cc:5940), not
        // "analysis".
        if !grouplist.contains("stackvars") {
            return None;
        }
        Some(Box::new(RuleStoreVarnode::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if crate::kuna_codespace::accesses(data, op) {
            return 0; // (kuna) C has no object there
        }
        let (baseoff, offoff) = match RuleLoadVarnode::check_spacebase(data, op) {
            Some(v) => v,
            None => return 0,
        };
        let size = size_of(data, in_vn(data, op, 2));
        let offoff = kuna_base::space::AddrSpace::address_to_byte(offoff, baseoff.get_word_size());
        let addr = Address::new(Rc::clone(&baseoff), offoff);
        if size == 2 && data.get_arch().carmel_entry_word && baseoff.get_name() == "DATA"
            && super::kuna_storecopyeffects::overlaps_long_read(data, &addr)
        {
            let ptr = in_vn(data, op, 1);
            if let Some(v) = data.vbank_mut().get_mut(ptr).filter(|v| v.is_constant()) {
                v.set_ptr_check();
            }
            return 0;
        }
        if !super::kuna_storecopyeffects::can_materialize(data, op, &addr, size) {
            return 0;
        }
        crate::kuna_stackparamviews::record_store(data, &addr, size);
        crate::kuna_localstackviews::record_store(data, op, &addr, size);
        let outvn = data.new_varnode_out_unlaned(size, &addr, op).expect("newVarnodeOut");
        // A later LOAD can still turn into a volatile read. That operation
        // names the address, not this definition, so keep the write alive.
        let keep = super::kuna_storecopyeffects::untyped_data(data, &addr, size);
        let out = data.vbank_mut().get_mut(outvn).expect("RuleStoreVarnode: stale out");
        out.set_stack_store();
        if keep {
            out.set_addr_force();
        }
        if crate::p6_variables::kuna_framejoin::joined_reload(data, op, &baseoff, offoff, size) {
            data.vbank_mut().get_mut(outvn).expect("stack store").set_auto_live_hold();
            data.joined_frame_stores.push(outvn);
        }
        data.op_remove_input(op, 1);
        data.op_remove_input(op, 0);
        set_opcode(data, op, OpCode::CPUI_COPY);
        // ActionInternalStorage flags an eventual-constant STORE of an
        // <internal_storage> register (e.g. MIPS gp) as unmapped; converting it to a
        // COPY here unmaps the destination stack slot so it does not propagate as a
        // local alias across calls.
        let store_unmapped = data.obank().get(op).map(|o| o.is_store_unmapped()).unwrap_or(false);
        if store_unmapped {
            data.scope_local_mark_not_mapped(&baseoff, offoff, size, false);
        }
        super::kuna_storecopyeffects::collapse(data, op);
        1
    }
}

// =============================================================================
// RuleSubExtComm  (ruleaction.cc:4407)
// =============================================================================

/// \brief Commute SUBPIECE and INT_ZEXT: `sub(zext(V),c) => zext(sub(V,c))`
/// (C++ `RuleSubExtComm`).  Also works with INT_SEXT.  Corner cases:
///   - `sub(zext(V),c) => sub(V,C)`
///   - `sub(zext(V),0) => zext(V)`
pub struct RuleSubExtComm;

impl RuleSubExtComm {
    pub fn new() -> RuleSubExtComm {
        RuleSubExtComm
    }
}

impl Default for RuleSubExtComm {
    fn default() -> Self {
        RuleSubExtComm::new()
    }
}

impl Rule for RuleSubExtComm {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleSubExtComm::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let base = in_vn(data, op, 0);
        if !is_written(data, base) {
            return 0;
        }
        let extop = def_of(data, base);
        let extcode = code(data, extop);
        if extcode != OpCode::CPUI_INT_ZEXT && extcode != OpCode::CPUI_INT_SEXT {
            return 0;
        }
        let invn = in_vn(data, extop, 0);
        if is_free(data, invn) {
            return 0;
        }
        let subcut = offset_of(data, in_vn(data, op, 1)) as int4;
        let outvn = out_vn(data, op);
        let outsize = size_of(data, outvn);
        let invn_size = size_of(data, invn);
        if outsize + subcut <= invn_size {
            crate::kuna_varhomes::note_read(data, op, base, invn);
            data.op_set_input(op, invn, 0).expect("RuleSubExtComm: opSetInput");
            if invn_size == outsize {
                data.op_remove_input(op, 1);
                set_opcode(data, op, OpCode::CPUI_COPY);
            }
            return 1;
        }

        if subcut >= invn_size {
            return 0;
        }

        let newvn;
        if subcut != 0 {
            let opaddr = addr_of(data, op);
            let newop = data.new_op(2, opaddr);
            set_opcode(data, newop, OpCode::CPUI_SUBPIECE);
            newvn = data.new_unique_out_unlaned(invn_size - subcut, newop).expect("newUniqueOut");
            let csize = size_of(data, in_vn(data, op, 1));
            let cvn = data.new_constant(csize, subcut as uintb);
            data.op_set_input(newop, cvn, 1).expect("RuleSubExtComm: opSetInput");
            data.op_set_input(newop, invn, 0).expect("RuleSubExtComm: opSetInput");
            data.op_insert_before(newop, op);
        } else {
            newvn = invn;
        }

        data.op_remove_input(op, 1);
        set_opcode(data, op, extcode);
        data.op_set_input(op, newvn, 0).expect("RuleSubExtComm: opSetInput");
        1
    }
}

// =============================================================================
// RuleSubCommute  (ruleaction.cc:4465)
// =============================================================================

/// \brief Commute SUBPIECE operations with earlier operations where possible
/// (C++ `RuleSubCommute`).  Pushes SUBPIECE earlier (preferring short forms) in
/// the hope it runs into a constant / INT_SEXT / INT_ZEXT and cancels.
/// A variable INT_LEFT count must fit the narrowed shift where that evaluates narrower.
pub struct RuleSubCommute;

impl RuleSubCommute {
    pub fn new() -> RuleSubCommute {
        RuleSubCommute
    }

    /// \brief Shrink the output of an extension to the given size (C++
    /// `RuleSubCommute::shortenExtension`, `ruleaction.cc:4485`).
    ///
    /// The output of an INT_ZEXT/INT_SEXT is replaced with a smaller/truncated
    /// Varnode; returns the new smaller Varnode.
    pub fn shorten_extension(data: &mut Funcdata, ext_op: OpId, max_size: int4) -> VarnodeId {
        let orig_out = out_vn(data, ext_op);
        let orig_size = size_of(data, orig_out);
        let mut addr = data.vbank().get(orig_out).expect("shorten_extension: stale out").get_addr().clone();
        if addr.is_big_endian() {
            addr = &addr + ((orig_size - max_size) as i64);
        }
        data.op_unset_output(ext_op);
        data.new_varnode_out_unlaned(max_size, &addr, ext_op).expect("newVarnodeOut")
    }

    /// \brief Eliminate input extensions on the given binary PcodeOp (C++
    /// `RuleSubCommute::cancelExtensions`, `ruleaction.cc:4505`).
    ///
    /// Returns true if `longform` was successfully modified.
    pub fn cancel_extensions(
        data: &mut Funcdata,
        longform: OpId,
        sub_op: OpId,
        mut ext0_in: VarnodeId,
        mut ext1_in: VarnodeId,
    ) -> bool {
        let max_size;
        let outvn = out_vn(data, longform);
        if data.lone_descend(outvn) != Some(sub_op) {
            return false;
        }
        let e0sz = size_of(data, ext0_in);
        let e1sz = size_of(data, ext1_in);
        if e0sz == e1sz {
            max_size = e0sz;
            if is_free(data, ext0_in) {
                return false;
            }
            if is_free(data, ext1_in) {
                return false;
            }
        } else if e0sz < e1sz {
            max_size = e1sz;
            if is_free(data, ext1_in) {
                return false;
            }
            let lin0 = in_vn(data, longform, 0);
            if data.lone_descend(lin0) != Some(longform) {
                return false;
            }
            let ext0_def = def_of(data, lin0);
            ext0_in = RuleSubCommute::shorten_extension(data, ext0_def, max_size);
        } else {
            max_size = e0sz;
            if is_free(data, ext0_in) {
                return false;
            }
            let lin1 = in_vn(data, longform, 1);
            if data.lone_descend(lin1) != Some(longform) {
                return false;
            }
            let ext1_def = def_of(data, lin1);
            ext1_in = RuleSubCommute::shorten_extension(data, ext1_def, max_size);
        }
        data.op_unset_output(longform);
        // Truncated longform output.
        let outvn = data.new_unique_out_unlaned(max_size, longform).expect("newUniqueOut");
        data.op_set_input(longform, ext0_in, 0).expect("cancel_extensions: opSetInput");
        data.op_set_input(longform, ext1_in, 1).expect("cancel_extensions: opSetInput");
        data.op_set_input(sub_op, outvn, 0).expect("cancel_extensions: opSetInput");
        true
    }
}

impl Default for RuleSubCommute {
    fn default() -> Self {
        RuleSubCommute::new()
    }
}

impl Rule for RuleSubCommute {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleSubCommute::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let base = in_vn(data, op, 0);
        if !is_written(data, base) {
            return 0;
        }
        let offset = offset_of(data, in_vn(data, op, 1)) as int4;
        let outvn = out_vn(data, op);
        {
            let ov = data.vbank().get(outvn).expect("RuleSubCommute: stale out");
            if ov.is_precis_lo() || ov.is_precis_hi() {
                return 0;
            }
        }
        let insize = size_of(data, base);
        let outsize = size_of(data, outvn);
        let longform = def_of(data, base);
        let mut j: int4 = -1;
        let mut byte_cancellation = None;
        match code(data, longform) {
            OpCode::CPUI_INT_LEFT => {
                j = 1; // Special processing for shift amount param
                if offset != 0 {
                    return 0;
                }
                let lin0 = in_vn(data, longform, 0);
                if is_written(data, lin0) {
                    let opc = code(data, def_of(data, lin0));
                    if opc != OpCode::CPUI_INT_ZEXT && opc != OpCode::CPUI_PIECE {
                        byte_cancellation =
                            crate::p3_dataflow::kuna_cancelbytearithmetic::find_cancellation(
                                data, op, longform, outsize,
                            );
                        if byte_cancellation.is_none() {
                            return 0;
                        }
                    }
                } else {
                    return 0;
                }
                let amount = data.vbank().get(in_vn(data, longform, 1)).expect("RuleSubCommute: shift amount");
                let limit = RuleZextCommute::count_limit(data, outsize);
                if !amount.is_constant()
                    && amount.get_nz_mask() >= limit
                    && limit < RuleZextCommute::count_limit(data, insize)
                {
                    return 0;
                }
            }
            OpCode::CPUI_INT_REM | OpCode::CPUI_INT_DIV => {
                // Only commutes if inputs are zero extended
                if offset != 0 {
                    return 0;
                }
                let lin0 = in_vn(data, longform, 0);
                if !is_written(data, lin0) {
                    return 0;
                }
                let zext0 = def_of(data, lin0);
                if code(data, zext0) != OpCode::CPUI_INT_ZEXT {
                    return 0;
                }
                let zext0_in = in_vn(data, zext0, 0);
                let lin1 = in_vn(data, longform, 1);
                if is_written(data, lin1) {
                    let zext1 = def_of(data, lin1);
                    if code(data, zext1) != OpCode::CPUI_INT_ZEXT {
                        return 0;
                    }
                    let zext1_in = in_vn(data, zext1, 0);
                    if size_of(data, zext1_in) > outsize || size_of(data, zext0_in) > outsize {
                        // Special case: PARTIAL commute of the SUBPIECE
                        if RuleSubCommute::cancel_extensions(data, longform, op, zext0_in, zext1_in) {
                            return 1; // Leave SUBPIECE intact
                        }
                        return 0;
                    }
                    // ZEXT sizes both not bigger -> commute SUBPIECE (fallthru)
                } else if is_constant(data, lin1) && (size_of(data, zext0_in) <= outsize) {
                    let val = offset_of(data, lin1);
                    let smallval = val & calc_mask(outsize);
                    if val != smallval {
                        return 0;
                    }
                } else {
                    return 0;
                }
            }
            OpCode::CPUI_INT_SREM | OpCode::CPUI_INT_SDIV => {
                // Only commutes if inputs are sign extended
                if offset != 0 {
                    return 0;
                }
                let lin0 = in_vn(data, longform, 0);
                if !is_written(data, lin0) {
                    return 0;
                }
                let sext0 = def_of(data, lin0);
                if code(data, sext0) != OpCode::CPUI_INT_SEXT {
                    return 0;
                }
                let sext0_in = in_vn(data, sext0, 0);
                let lin1 = in_vn(data, longform, 1);
                if is_written(data, lin1) {
                    let sext1 = def_of(data, lin1);
                    if code(data, sext1) != OpCode::CPUI_INT_SEXT {
                        return 0;
                    }
                    let sext1_in = in_vn(data, sext1, 0);
                    if size_of(data, sext1_in) > outsize || size_of(data, sext0_in) > outsize {
                        // Special case: PARTIAL commute of the SUBPIECE
                        if RuleSubCommute::cancel_extensions(data, longform, op, sext0_in, sext1_in) {
                            return 1; // Leave SUBPIECE intact
                        }
                        return 0;
                    }
                    // SEXT sizes both not bigger -> commute SUBPIECE (fallthru)
                } else if is_constant(data, lin1) && (size_of(data, sext0_in) <= outsize) {
                    let val = offset_of(data, lin1);
                    let mut smallval = val & calc_mask(outsize);
                    smallval = sign_extend_sized(smallval, outsize, insize);
                    if val != smallval {
                        return 0;
                    }
                } else {
                    return 0;
                }
            }
            OpCode::CPUI_INT_ADD => {
                if offset != 0 {
                    return 0; // Only commutes with least significant SUBPIECE
                }
                // Deconflict RulePtrArith
                let lin0 = in_vn(data, longform, 0);
                if data.vbank().get(lin0).expect("RuleSubCommute: stale lin0").is_spacebase() {
                    return 0;
                }
            }
            OpCode::CPUI_INT_MULT => {
                if offset != 0 {
                    return 0; // Only commutes with least significant SUBPIECE
                }
            }
            // Bitwise ops, type of subpiece doesn't matter
            OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR => {}
            _ => {
                // Most ops don't commute
                return 0;
            }
        }

        // Make sure no other piece of base is getting used
        if data.lone_descend(base) != Some(op) {
            return 0;
        }

        if offset == 0 {
            // Look for overlap with RuleSubZext
            let nextop = data.lone_descend(outvn);
            if let Some(nextop) = nextop {
                if code(data, nextop) == OpCode::CPUI_INT_ZEXT
                    && size_of(data, out_vn(data, nextop)) == insize
                {
                    return 0;
                }
            }
        }

        if let Some(plan) = byte_cancellation {
            crate::p3_dataflow::kuna_cancelbytearithmetic::apply_cancellation(data, plan);
            return 1;
        }

        let numinput = data.obank().get(longform).expect("RuleSubCommute: stale longform").num_input();
        let mut last_in: Option<VarnodeId> = None;
        let mut new_vn: Option<VarnodeId> = None;
        for i in 0..numinput {
            let vn = in_vn(data, longform, i);
            if i != j {
                //   if inputs are the same.  The else-branch only runs when
                //   `last_in == Some(vn)` *and* `new_vn` is already Some.
                match new_vn.filter(|_| last_in == Some(vn)) {
                    Some(existing) => {
                        data.op_set_input(longform, existing, i)
                            .expect("RuleSubCommute: opSetInput");
                    }
                    None => {
                        let opaddr = addr_of(data, op);
                        let newsub = data.new_op(2, opaddr); // Commuted SUBPIECE op
                        set_opcode(data, newsub, OpCode::CPUI_SUBPIECE);
                        let nv = data.new_unique_out_unlaned(outsize, newsub).expect("newUniqueOut");
                        new_vn = Some(nv);
                        data.op_set_input(longform, nv, i).expect("RuleSubCommute: opSetInput");
                        // vn may be free, set as input after setting newVn
                        data.op_set_input(newsub, vn, 0).expect("RuleSubCommute: opSetInput");
                        let cvn = data.new_constant(4, offset as uintb);
                        data.op_set_input(newsub, cvn, 1).expect("RuleSubCommute: opSetInput");
                        data.op_insert_before(newsub, longform);
                    }
                }
            }
            last_in = Some(vn);
        }
        data.op_move_output(longform, outvn).expect("opSetOutput");
        // Get rid of old SUBPIECE
        data.op_destroy(op);
        1
    }
}

// =============================================================================
// RuleConcatCommute  (ruleaction.cc:4677)
// =============================================================================

/// \brief Commute PIECE with INT_AND, INT_OR, and INT_XOR (C++
/// `RuleConcatCommute`):
///   - `concat( V & c, W)  =>  concat(V,W) & (c<<16 | 0xffff)`
///   - `concat( V, W | c)  =>  concat(V,W) | c`
pub struct RuleConcatCommute;

impl RuleConcatCommute {
    pub fn new() -> RuleConcatCommute {
        RuleConcatCommute
    }
}

impl Default for RuleConcatCommute {
    fn default() -> Self {
        RuleConcatCommute::new()
    }
}

impl Rule for RuleConcatCommute {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleConcatCommute::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if crate::p3_dataflow::kuna_floatnegpiece::recover(data, op) {
            return 1;
        }
        let outsz = size_of(data, out_vn(data, op));
        // FIXME precision for constants
        if outsz as usize > std::mem::size_of::<uintb>() {
            return 0;
        }
        for i in 0..2i32 {
            let vn = in_vn(data, op, i);
            if !is_written(data, vn) {
                continue;
            }
            let logicop = def_of(data, vn);
            let opc = code(data, logicop);
            let hi;
            let lo;
            let mut val: uintb;
            if opc == OpCode::CPUI_INT_OR || opc == OpCode::CPUI_INT_XOR {
                let lc1 = in_vn(data, logicop, 1);
                if !is_constant(data, lc1) {
                    continue;
                }
                val = offset_of(data, lc1);
                if i == 0 {
                    hi = in_vn(data, logicop, 0);
                    lo = in_vn(data, op, 1);
                    val <<= 8 * (size_of(data, lo) as u32);
                } else {
                    hi = in_vn(data, op, 0);
                    lo = in_vn(data, logicop, 0);
                }
            } else if opc == OpCode::CPUI_INT_AND {
                let lc1 = in_vn(data, logicop, 1);
                if !is_constant(data, lc1) {
                    continue;
                }
                val = offset_of(data, lc1);
                if i == 0 {
                    hi = in_vn(data, logicop, 0);
                    lo = in_vn(data, op, 1);
                    val <<= 8 * (size_of(data, lo) as u32);
                    val |= calc_mask(size_of(data, lo));
                } else {
                    hi = in_vn(data, op, 0);
                    lo = in_vn(data, logicop, 0);
                    val |= calc_mask(size_of(data, hi)) << (8 * (size_of(data, lo) as u32));
                }
            } else {
                continue;
            }
            if is_free(data, hi) {
                continue;
            }
            if is_free(data, lo) {
                continue;
            }
            let opaddr = addr_of(data, op);
            let newconcat = data.new_op(2, opaddr);
            set_opcode(data, newconcat, OpCode::CPUI_PIECE);
            let newvn = data.new_unique_out_unlaned(outsz, newconcat).expect("newUniqueOut");
            data.op_set_input(newconcat, hi, 0).expect("RuleConcatCommute: opSetInput");
            data.op_set_input(newconcat, lo, 1).expect("RuleConcatCommute: opSetInput");
            data.op_insert_before(newconcat, op);
            set_opcode(data, op, opc);
            data.op_set_input(op, newvn, 0).expect("RuleConcatCommute: opSetInput");
            let newvn_size = size_of(data, newvn);
            let cvn = data.new_constant(newvn_size, val);
            data.op_set_input(op, cvn, 1).expect("RuleConcatCommute: opSetInput");
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleConcatZext  (ruleaction.cc:4808)
// =============================================================================

/// \brief Commute PIECE with INT_ZEXT: `concat(zext(V),W) => zext(concat(V,W))`
/// (C++ `RuleConcatZext`).
pub struct RuleConcatZext;

impl RuleConcatZext {
    pub fn new() -> RuleConcatZext {
        RuleConcatZext
    }
}

impl Default for RuleConcatZext {
    fn default() -> Self {
        RuleConcatZext::new()
    }
}

impl Rule for RuleConcatZext {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleConcatZext::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let mut hi = in_vn(data, op, 0);
        if !is_written(data, hi) {
            return 0;
        }
        let zextop = def_of(data, hi);
        if code(data, zextop) != OpCode::CPUI_INT_ZEXT {
            return 0;
        }
        let lo = in_vn(data, op, 1);
        if crate::p4_calls::kuna_pairslots::is_pair_value(data, [hi, lo].map(|vn| size_of(data, vn))) {
            return 0;
        }
        hi = in_vn(data, zextop, 0);
        if is_free(data, hi) {
            return 0;
        }
        if is_free(data, lo) {
            return 0;
        }

        // Create new (earlier) concat out of hi and lo
        let opaddr = addr_of(data, op);
        let newconcat = data.new_op(2, opaddr);
        set_opcode(data, newconcat, OpCode::CPUI_PIECE);
        let newvn = data.new_unique_out_unlaned(size_of(data, hi) + size_of(data, lo), newconcat).expect("newUniqueOut");
        data.op_set_input(newconcat, hi, 0).expect("RuleConcatZext: opSetInput");
        data.op_set_input(newconcat, lo, 1).expect("RuleConcatZext: opSetInput");
        data.op_insert_before(newconcat, op);

        // Change original op into a ZEXT
        data.op_remove_input(op, 1);
        data.op_set_input(op, newvn, 0).expect("RuleConcatZext: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_ZEXT);
        1
    }
}

// =============================================================================
// RuleZextCommute  (ruleaction.cc:4846)
// =============================================================================

/// \brief Commute INT_ZEXT with INT_RIGHT: `zext(V) >> W => zext(V >> W)`
/// (C++ `RuleZextCommute`). Counts must fit the width the narrowed shift evaluates at.
pub struct RuleZextCommute;

impl RuleZextCommute {
    pub fn new() -> RuleZextCommute {
        RuleZextCommute
    }

    /// The smallest count a narrowed shift of `V` cannot print with: `V`'s bit width, or 32
    /// when the output language promotes a sub-`int` `V` to a 4-byte `int` first.
    fn count_limit(data: &Funcdata, size: int4) -> uintb {
        let arch = data.get_arch();
        let int_size = arch.types().map(|t| t.get_size_of_int()).filter(|&s| s > 0).unwrap_or(4);
        let width = if arch.int_promotion && int_size == 4 { size.max(4) } else { size };
        width as uintb * 8
    }
}

impl Default for RuleZextCommute {
    fn default() -> Self {
        RuleZextCommute::new()
    }
}

impl Rule for RuleZextCommute {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_RIGHT]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleZextCommute::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let zextvn = in_vn(data, op, 0);
        if !is_written(data, zextvn) {
            return 0;
        }
        let zextop = def_of(data, zextvn);
        if code(data, zextop) != OpCode::CPUI_INT_ZEXT {
            return 0;
        }
        let zextin = in_vn(data, zextop, 0);
        if is_free(data, zextin) {
            return 0;
        }
        let savn = in_vn(data, op, 1);
        if !is_constant(data, savn) && is_free(data, savn) {
            return 0;
        }
        let amount = data.vbank().get(savn).expect("RuleZextCommute: shift amount");
        let maximum = if amount.is_constant() { amount.get_offset() } else { amount.get_nz_mask() };
        if maximum >= Self::count_limit(data, size_of(data, zextin)) {
            return 0;
        }

        let opaddr = addr_of(data, op);
        let newop = data.new_op(2, opaddr);
        set_opcode(data, newop, OpCode::CPUI_INT_RIGHT);
        let newout = data.new_unique_out_unlaned(size_of(data, zextin), newop).expect("newUniqueOut");
        data.op_remove_input(op, 1);
        data.op_set_input(op, newout, 0).expect("RuleZextCommute: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_ZEXT);
        data.op_set_input(newop, zextin, 0).expect("RuleZextCommute: opSetInput");
        data.op_set_input(newop, savn, 1).expect("RuleZextCommute: opSetInput");
        data.op_insert_before(newop, op);
        1
    }
}

// =============================================================================
// RuleZextShiftZext  (ruleaction.cc:4879)
// =============================================================================

/// \brief Simplify multiple INT_ZEXT operations:
/// `zext( zext(V) << c ) => zext(V) << c` (C++ `RuleZextShiftZext`).
pub struct RuleZextShiftZext;

impl RuleZextShiftZext {
    pub fn new() -> RuleZextShiftZext {
        RuleZextShiftZext
    }
}

impl Default for RuleZextShiftZext {
    fn default() -> Self {
        RuleZextShiftZext::new()
    }
}

impl Rule for RuleZextShiftZext {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ZEXT]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleZextShiftZext::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let invn = in_vn(data, op, 0);
        if !is_written(data, invn) {
            return 0;
        }
        let shiftop = def_of(data, invn);
        if code(data, shiftop) == OpCode::CPUI_INT_ZEXT {
            // Check for ZEXT( ZEXT( a ) )
            let vn = in_vn(data, shiftop, 0);
            if is_free(data, vn) {
                return 0;
            }
            // Only propagate if -op- is only use of -invn-
            if data.lone_descend(invn) != Some(op) {
                return 0;
            }
            data.op_set_input(op, vn, 0).expect("RuleZextShiftZext: opSetInput");
            return 1;
        }
        if code(data, shiftop) != OpCode::CPUI_INT_LEFT {
            return 0;
        }
        if !is_constant(data, in_vn(data, shiftop, 1)) {
            return 0;
        }
        let sin0 = in_vn(data, shiftop, 0);
        if !is_written(data, sin0) {
            return 0;
        }
        let zext2op = def_of(data, sin0);
        if code(data, zext2op) != OpCode::CPUI_INT_ZEXT {
            return 0;
        }
        let rootvn = in_vn(data, zext2op, 0);
        if is_free(data, rootvn) {
            return 0;
        }

        let sa = offset_of(data, in_vn(data, shiftop, 1));
        let zext2_out_size = size_of(data, out_vn(data, zext2op));
        if sa > 8 * ((zext2_out_size - size_of(data, rootvn)) as uintb) {
            return 0; // Shift might lose bits off the top
        }
        let opaddr = addr_of(data, op);
        let newop = data.new_op(1, opaddr);
        set_opcode(data, newop, OpCode::CPUI_INT_ZEXT);
        let outvn = data.new_unique_out_unlaned(size_of(data, out_vn(data, op)), newop).expect("newUniqueOut");
        data.op_set_input(newop, rootvn, 0).expect("RuleZextShiftZext: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_LEFT);
        data.op_set_input(op, outvn, 0).expect("RuleZextShiftZext: opSetInput");
        let cvn = data.new_constant(4, sa);
        data.op_insert_input(op, cvn, 1).expect("RuleZextShiftZext: opInsertInput");
        data.op_insert_before(newop, op);
        1
    }
}

// =============================================================================
// RuleShiftAnd  (ruleaction.cc:4923)
// =============================================================================

/// \brief Eliminate any INT_AND when the bits it zeroes out are discarded by a
/// shift (C++ `RuleShiftAnd`).  Also handles bits that are already zero.
pub struct RuleShiftAnd;

impl RuleShiftAnd {
    pub fn new() -> RuleShiftAnd {
        RuleShiftAnd
    }
}

impl Default for RuleShiftAnd {
    fn default() -> Self {
        RuleShiftAnd::new()
    }
}

impl Rule for RuleShiftAnd {
    fn get_op_list(&self) -> Vec<OpCode> {
        // C++ pushes INT_RIGHT, INT_LEFT, INT_MULT in this order.
        vec![OpCode::CPUI_INT_RIGHT, OpCode::CPUI_INT_LEFT, OpCode::CPUI_INT_MULT]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleShiftAnd::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let cvn = in_vn(data, op, 1);
        if !is_constant(data, cvn) {
            return 0;
        }
        let shiftin = in_vn(data, op, 0);
        if !is_written(data, shiftin) {
            return 0;
        }
        let andop = def_of(data, shiftin);
        if code(data, andop) != OpCode::CPUI_INT_AND {
            return 0;
        }
        let maskvn = in_vn(data, andop, 1);
        if !is_constant(data, maskvn) {
            return 0;
        }
        let mut mask = offset_of(data, maskvn);
        let invn = in_vn(data, andop, 0);
        if is_free(data, invn) {
            return 0;
        }

        let mut opc = code(data, op);
        let sa: int4;
        if opc == OpCode::CPUI_INT_RIGHT || opc == OpCode::CPUI_INT_LEFT {
            sa = offset_of(data, cvn) as int4;
        } else {
            // Make sure the multiply is really a shift
            sa = leastsigbit_set(offset_of(data, cvn));
            if sa <= 0 {
                return 0;
            }
            let mut testval: uintb = 1;
            testval <<= sa as u32;
            if testval != offset_of(data, cvn) {
                return 0;
            }
            opc = OpCode::CPUI_INT_LEFT; // Treat CPUI_INT_MULT as CPUI_INT_LEFT
        }
        let mut nzm = nzmask_of(data, invn);
        let fullmask = calc_mask(size_of(data, invn));
        if opc == OpCode::CPUI_INT_RIGHT {
            // C++ `nzm >>= sa; mask >>= sa;` — `sa` is an int4 from a constant
            // operand and may be >= 64 (legal p-code) or have a negative (int4)
            // cast; on the x86 target the shift count is masked to `& 63`, so
            // use wshr (ADR 0003: wrapping shift mandatory for data-derived
            // counts). cast: matches C++ `(int4) >> ` count, x86 `& 63`.
            nzm = nzm.wshr(sa as u32);
            mask = mask.wshr(sa as u32);
        } else {
            nzm = nzm.wshl(sa as u32);
            mask = mask.wshl(sa as u32);
            nzm &= fullmask;
            mask &= fullmask;
        }
        if (mask & nzm) != nzm {
            return 0;
        }
        // Bypass the INT_AND
        data.op_set_input(op, invn, 0).expect("RuleShiftAnd: opSetInput");
        1
    }
}

// =============================================================================
// RuleConcatZero  (ruleaction.cc:4979)
// =============================================================================

/// \brief Simplify concatenation with zero: `concat(V,0) => zext(V) << c`
/// (C++ `RuleConcatZero`).
pub struct RuleConcatZero;

impl RuleConcatZero {
    pub fn new() -> RuleConcatZero {
        RuleConcatZero
    }
}

impl Default for RuleConcatZero {
    fn default() -> Self {
        RuleConcatZero::new()
    }
}

impl Rule for RuleConcatZero {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleConcatZero::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if crate::kuna_aggregatefields::keeps_structured_concat(data, op) {
            return 0;
        }
        let in1 = in_vn(data, op, 1);
        if !is_constant(data, in1) {
            return 0;
        }
        if offset_of(data, in1) != 0 {
            return 0;
        }

        let sa = 8 * size_of(data, in1);
        let highvn = in_vn(data, op, 0);
        let opaddr = addr_of(data, op);
        let newop = data.new_op(1, opaddr);
        let outvn = data.new_unique_out_unlaned(size_of(data, out_vn(data, op)), newop).expect("newUniqueOut");
        set_opcode(data, newop, OpCode::CPUI_INT_ZEXT);
        set_opcode(data, op, OpCode::CPUI_INT_LEFT);
        data.op_set_input(op, outvn, 0).expect("RuleConcatZero: opSetInput");
        let cvn = data.new_constant(4, sa as uintb);
        data.op_set_input(op, cvn, 1).expect("RuleConcatZero: opSetInput");
        data.op_set_input(newop, highvn, 0).expect("RuleConcatZero: opSetInput");
        data.op_insert_before(newop, op);
        1
    }
}

// =============================================================================
// RuleConcatLeftShift  (ruleaction.cc:5006)
// =============================================================================

/// \brief Simplify concatenation of extended value:
/// `concat(V, zext(W) << c) => concat( concat(V,W), 0)` (C++
/// `RuleConcatLeftShift`).
pub struct RuleConcatLeftShift;

impl RuleConcatLeftShift {
    pub fn new() -> RuleConcatLeftShift {
        RuleConcatLeftShift
    }
}

impl Default for RuleConcatLeftShift {
    fn default() -> Self {
        RuleConcatLeftShift::new()
    }
}

impl Rule for RuleConcatLeftShift {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleConcatLeftShift::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn2 = in_vn(data, op, 1);
        if !is_written(data, vn2) {
            return 0;
        }
        let shiftop = def_of(data, vn2);
        if code(data, shiftop) != OpCode::CPUI_INT_LEFT {
            return 0;
        }
        let shift_sa = in_vn(data, shiftop, 1);
        if !is_constant(data, shift_sa) {
            return 0; // Must be a constant shift
        }
        let mut sa = offset_of(data, shift_sa) as int4;
        if (sa & 7) != 0 {
            return 0; // Not a multiple of 8
        }
        let tmpvn = in_vn(data, shiftop, 0);
        if !is_written(data, tmpvn) {
            return 0;
        }
        let zextop = def_of(data, tmpvn);
        if code(data, zextop) != OpCode::CPUI_INT_ZEXT {
            return 0;
        }
        let b = in_vn(data, zextop, 0);
        if is_free(data, b) {
            return 0;
        }
        let vn1 = in_vn(data, op, 0);
        if is_free(data, vn1) {
            return 0;
        }
        sa /= 8; // bits to bytes
        // Must shift to most sig boundary
        if sa + size_of(data, b) != size_of(data, tmpvn) {
            return 0;
        }

        let opaddr = addr_of(data, op);
        let newop = data.new_op(2, opaddr);
        set_opcode(data, newop, OpCode::CPUI_PIECE);
        let newout = data.new_unique_out_unlaned(size_of(data, vn1) + size_of(data, b), newop).expect("newUniqueOut");
        data.op_set_input(newop, vn1, 0).expect("RuleConcatLeftShift: opSetInput");
        data.op_set_input(newop, b, 1).expect("RuleConcatLeftShift: opSetInput");
        data.op_insert_before(newop, op);
        data.op_set_input(op, newout, 0).expect("RuleConcatLeftShift: opSetInput");
        let csize = size_of(data, out_vn(data, op)) - size_of(data, newout);
        let cvn = data.new_constant(csize, 0);
        data.op_set_input(op, cvn, 1).expect("RuleConcatLeftShift: opSetInput");
        1
    }
}

// =============================================================================
// RuleSubZext  (ruleaction.cc:5046)
// =============================================================================

/// \brief Simplify INT_ZEXT applied to SUBPIECE expressions (C++ `RuleSubZext`):
///   - `zext( sub( V, 0) )        =>    V & mask`
///   - `zext( sub( V, c) )        =>    (V >> c*8) & mask`
///   - `zext( sub( V, c) >> d )   =>    (V >> (c*8+d)) & mask`
pub struct RuleSubZext;

impl RuleSubZext {
    pub fn new() -> RuleSubZext {
        RuleSubZext
    }
}

impl Default for RuleSubZext {
    fn default() -> Self {
        RuleSubZext::new()
    }
}

impl Rule for RuleSubZext {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ZEXT]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleSubZext::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let subvn = in_vn(data, op, 0);
        if !is_written(data, subvn) {
            return 0;
        }
        let mut subop = def_of(data, subvn);
        let outvn = out_vn(data, op);
        let out_size = size_of(data, outvn);
        if code(data, subop) == OpCode::CPUI_SUBPIECE {
            let basevn = in_vn(data, subop, 0);
            if is_free(data, basevn) {
                return 0;
            }
            // Truncating then extending to same size
            if size_of(data, basevn) != out_size {
                return 0;
            }
            if size_of(data, basevn) as usize > std::mem::size_of::<uintb>() {
                return 0;
            }
            let sub_in1 = in_vn(data, subop, 1);
            if offset_of(data, sub_in1) != 0 {
                // If truncating from middle: there must be no other use of subvn
                if data.lone_descend(subvn) != Some(op) {
                    return 0;
                }
                let basesize = size_of(data, basevn);
                let newvn = data.new_unique(basesize, None);
                let constvn = in_vn(data, subop, 1);
                let csize = size_of(data, constvn);
                let right_val = offset_of(data, constvn) * 8;
                data.op_set_input(op, newvn, 0).expect("RuleSubZext: opSetInput");
                set_opcode(data, subop, OpCode::CPUI_INT_RIGHT); // truncation -> shift
                let rc = data.new_constant(csize, right_val);
                data.op_set_input(subop, rc, 1).expect("RuleSubZext: opSetInput");
                data.op_move_output(subop, newvn).expect("opSetOutput");
            } else {
                data.op_set_input(op, basevn, 0).expect("RuleSubZext: opSetInput");
            }
            let val = calc_mask(size_of(data, subvn));
            let basesize = size_of(data, basevn);
            let constvn = data.new_constant(basesize, val);
            set_opcode(data, op, OpCode::CPUI_INT_AND);
            data.op_insert_input(op, constvn, 1).expect("RuleSubZext: opInsertInput");
            return 1;
        } else if code(data, subop) == OpCode::CPUI_INT_RIGHT {
            let shiftop = subop;
            let shift_sa = in_vn(data, shiftop, 1);
            if !is_constant(data, shift_sa) {
                return 0;
            }
            let midvn = in_vn(data, shiftop, 0);
            if !is_written(data, midvn) {
                return 0;
            }
            subop = def_of(data, midvn);
            if code(data, subop) != OpCode::CPUI_SUBPIECE {
                return 0;
            }
            let basevn = in_vn(data, subop, 0);
            if is_free(data, basevn) {
                return 0;
            }
            // Truncating then extending to same size
            if size_of(data, basevn) != out_size {
                return 0;
            }
            if data.lone_descend(midvn) != Some(shiftop) {
                return 0;
            }
            if data.lone_descend(subvn) != Some(op) {
                return 0;
            }
            let val = calc_mask(size_of(data, midvn)); // Mask based on truncated size
            let sa = offset_of(data, in_vn(data, shiftop, 1)); // shift shrinks the mask
            // C++ `val >>= sa;` — `sa` is a uintb from a constant operand and may
            // be >= 64 (legal p-code); the x86 target masks the count to `& 63`,
            // so use wshr (ADR 0003). cast: low 6 bits of `sa` are the x86 mask.
            let val = val.wshr(sa as u32);
            // total shift = truncation + small shift
            let sa = sa + offset_of(data, in_vn(data, subop, 1)) * 8;
            let basesize = size_of(data, basevn);
            let newvn = data.new_unique(basesize, None);
            data.op_set_input(op, newvn, 0).expect("RuleSubZext: opSetInput");
            data.op_set_input(shiftop, basevn, 0).expect("RuleSubZext: opSetInput"); // full value
            let shift_in1_size = size_of(data, in_vn(data, shiftop, 1));
            let sc = data.new_constant(shift_in1_size, sa); // by the combined amount
            data.op_set_input(shiftop, sc, 1).expect("RuleSubZext: opSetInput");
            data.op_move_output(shiftop, newvn).expect("opSetOutput");
            let constvn = data.new_constant(basesize, val);
            set_opcode(data, op, OpCode::CPUI_INT_AND); // Turn the ZEXT into an AND
            data.op_insert_input(op, constvn, 1).expect("RuleSubZext: opInsertInput");
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleSubCancel  (ruleaction.cc:5122)
// =============================================================================

/// \brief Simplify composition of SUBPIECE with INT_ZEXT, INT_SEXT, and INT_AND
/// (C++ `RuleSubCancel`).  The SUBPIECE may partially or wholly cancel:
///   - `sub(zext(V),0)  =>  zext(V)` / `V` / `sub(V)`
///   - `sub(V & 0xffff, 0)  =>  sub(V)`
///   - corner: `sub(zext(V),c)  =>  0  when c is big enough`
pub struct RuleSubCancel;

impl RuleSubCancel {
    pub fn new() -> RuleSubCancel {
        RuleSubCancel
    }
}

impl Default for RuleSubCancel {
    fn default() -> Self {
        RuleSubCancel::new()
    }
}

impl Rule for RuleSubCancel {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleSubCancel::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let base = in_vn(data, op, 0);
        if !is_written(data, base) {
            return 0;
        }
        let extop = def_of(data, base);
        let mut opc = code(data, extop);
        if opc != OpCode::CPUI_INT_ZEXT
            && opc != OpCode::CPUI_INT_SEXT
            && opc != OpCode::CPUI_INT_AND
        {
            return 0;
        }
        let offset = offset_of(data, in_vn(data, op, 1)) as int4;
        let outsize = size_of(data, out_vn(data, op));

        if opc == OpCode::CPUI_INT_AND {
            let cvn = in_vn(data, extop, 1);
            if offset == 0 && is_constant(data, cvn) && offset_of(data, cvn) == calc_mask(outsize) {
                let thruvn = in_vn(data, extop, 0);
                if !is_free(data, thruvn) {
                    data.op_set_input(op, thruvn, 0).expect("RuleSubCancel: opSetInput");
                    return 1;
                }
            }
            return 0;
        }
        let insize = size_of(data, base);
        let farinsize = size_of(data, in_vn(data, extop, 0));

        let mut thruvn: VarnodeId;
        if offset == 0 {
            // SUBPIECE is of least sig part
            thruvn = in_vn(data, extop, 0); // Something still comes through
            if is_free(data, thruvn) {
                if is_constant(data, thruvn)
                    && (insize as usize > std::mem::size_of::<uintb>())
                    && (outsize == farinsize)
                {
                    // Constant too big to represent, elimination is total
                    opc = OpCode::CPUI_COPY;
                    let tsize = size_of(data, thruvn);
                    let toff = offset_of(data, thruvn);
                    thruvn = data.new_constant(tsize, toff); // with new constant varnode
                } else {
                    return 0; // original is constant or undefined: don't proceed
                }
            } else if outsize == farinsize {
                opc = OpCode::CPUI_COPY; // Total elimination of extension
            } else if outsize < farinsize {
                opc = OpCode::CPUI_SUBPIECE;
            }
        } else if (opc == OpCode::CPUI_INT_ZEXT) && (farinsize <= offset) {
            // output contains nothing of the original input
            opc = OpCode::CPUI_COPY; // Nothing but zero coming through
            thruvn = data.new_constant(outsize, 0);
        } else {
            // Missing one case here
            return 0;
        }

        set_opcode(data, op, opc); // SUBPIECE <- EXT replaced with one op
        data.op_set_input(op, thruvn, 0).expect("RuleSubCancel: opSetInput");

        if opc != OpCode::CPUI_SUBPIECE {
            data.op_remove_input(op, 1); // ZEXT, SEXT, or COPY has only 1 input
        }
        1
    }
}

// =============================================================================
// RuleShiftSub  (ruleaction.cc:5203)
// =============================================================================

/// \brief Simplify SUBPIECE applied to INT_LEFT:
/// `sub( V << 8*k, c) => sub(V,c-k)` (C++ `RuleShiftSub`).
pub struct RuleShiftSub;

impl RuleShiftSub {
    pub fn new() -> RuleShiftSub {
        RuleShiftSub
    }
}

impl Default for RuleShiftSub {
    fn default() -> Self {
        RuleShiftSub::new()
    }
}

impl Rule for RuleShiftSub {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleShiftSub::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in0 = in_vn(data, op, 0);
        if !is_written(data, in0) {
            return 0;
        }
        let shiftop = def_of(data, in0);
        if code(data, shiftop) != OpCode::CPUI_INT_LEFT {
            return 0;
        }
        let sa = in_vn(data, shiftop, 1);
        if !is_constant(data, sa) {
            return 0;
        }
        let n = offset_of(data, sa) as int4;
        if (n & 7) != 0 {
            return 0; // Must shift by a multiple of 8 bits
        }
        let mut c = offset_of(data, in_vn(data, op, 1)) as int4;
        let vn = in_vn(data, shiftop, 0);
        if is_free(data, vn) {
            return 0;
        }
        let insize = size_of(data, vn);
        let outsize = size_of(data, out_vn(data, op));
        c -= n / 8;
        // natural truncation?
        if c < 0 || c + outsize > insize {
            return 0;
        }
        data.op_set_input(op, vn, 0).expect("RuleShiftSub: opSetInput");
        let csize = size_of(data, in_vn(data, op, 1));
        let cvn = data.new_constant(csize, c as uintb);
        data.op_set_input(op, cvn, 1).expect("RuleShiftSub: opSetInput");
        1
    }
}

// =============================================================================
// RuleHumptyDumpty  (ruleaction.cc:5234)
// =============================================================================

/// \brief Simplify break and rejoin: `concat( sub(V,c), sub(V,0) ) => V`
/// (C++ `RuleHumptyDumpty`).  Variation: `concat( sub(V,c), sub(V,d) ) => sub(V,d)`.
pub struct RuleHumptyDumpty;

impl RuleHumptyDumpty {
    pub fn new() -> RuleHumptyDumpty {
        RuleHumptyDumpty
    }
}

impl Default for RuleHumptyDumpty {
    fn default() -> Self {
        RuleHumptyDumpty::new()
    }
}

impl Rule for RuleHumptyDumpty {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleHumptyDumpty::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn1 = in_vn(data, op, 0);
        if !is_written(data, vn1) {
            return 0;
        }
        let sub1 = def_of(data, vn1);
        if code(data, sub1) != OpCode::CPUI_SUBPIECE {
            return 0; // from piece1
        }
        let vn2 = in_vn(data, op, 1);
        if !is_written(data, vn2) {
            return 0;
        }
        let sub2 = def_of(data, vn2);
        if code(data, sub2) != OpCode::CPUI_SUBPIECE {
            return 0; // from piece2
        }

        let root = in_vn(data, sub1, 0);
        if root != in_vn(data, sub2, 0) {
            return 0; // pieces of the same whole
        }

        let pos1 = offset_of(data, in_vn(data, sub1, 1));
        let pos2 = offset_of(data, in_vn(data, sub2, 1));
        let size1 = size_of(data, vn1);
        let size2 = size_of(data, vn2);

        // Pieces do not match up
        if pos1 != pos2 + (size2 as uintb) {
            return 0;
        }

        // Pieced together whole thing
        if pos2 == 0 && (size1 + size2 == size_of(data, root)) {
            data.op_remove_input(op, 1);
            data.op_set_input(op, root, 0).expect("RuleHumptyDumpty: opSetInput");
            set_opcode(data, op, OpCode::CPUI_COPY);
        } else {
            // Pieced together a larger part of the whole
            data.op_set_input(op, root, 0).expect("RuleHumptyDumpty: opSetInput");
            let csize = size_of(data, in_vn(data, sub2, 1));
            let cvn = data.new_constant(csize, pos2);
            data.op_set_input(op, cvn, 1).expect("RuleHumptyDumpty: opSetInput");
            set_opcode(data, op, OpCode::CPUI_SUBPIECE);
        }
        1
    }
}

// =============================================================================
// RuleDumptyHump  (ruleaction.cc:5285)
// =============================================================================

/// \brief Simplify join and break apart: `sub( concat(V,W), c) => sub(W,c)`
/// (C++ `RuleDumptyHump`).  Variants:
///   - `sub( concat(V,W), 0)  =>  W`
///   - `sub( concat(V,W), c)  =>  V`
///   - `sub( concat(V,W), c)  =>  sub(V,c)`
pub struct RuleDumptyHump;

impl RuleDumptyHump {
    pub fn new() -> RuleDumptyHump {
        RuleDumptyHump
    }
}

impl Default for RuleDumptyHump {
    fn default() -> Self {
        RuleDumptyHump::new()
    }
}

impl Rule for RuleDumptyHump {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleDumptyHump::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let base = in_vn(data, op, 0);
        if !is_written(data, base) {
            return 0;
        }
        let pieceop = def_of(data, base);
        if code(data, pieceop) != OpCode::CPUI_PIECE {
            return 0;
        }
        let mut offset = offset_of(data, in_vn(data, op, 1)) as int4;
        let outsize = size_of(data, out_vn(data, op));

        let vn1 = in_vn(data, pieceop, 0);
        let vn2 = in_vn(data, pieceop, 1);

        let vn;
        if offset < size_of(data, vn2) {
            // Sub draws from vn2
            if offset + outsize > size_of(data, vn2) {
                return 0; // Also from vn1
            }
            vn = vn2;
        } else {
            // Sub draws from vn1
            vn = vn1;
            offset -= size_of(data, vn2); // offset relative to vn1
        }

        if is_free(data, vn) && !is_constant(data, vn) {
            return 0;
        }
        if (offset == 0) && (outsize == size_of(data, vn)) {
            // Eliminate SUB and CONCAT altogether
            set_opcode(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1);
            data.op_set_input(op, vn, 0).expect("RuleDumptyHump: opSetInput"); // Skip over CONCAT
        } else {
            // Eliminate CONCAT and adjust SUB
            data.op_set_input(op, vn, 0).expect("RuleDumptyHump: opSetInput"); // Skip over CONCAT
            let cvn = data.new_constant(4, offset as uintb);
            data.op_set_input(op, cvn, 1).expect("RuleDumptyHump: opSetInput");
        }
        1
    }
}

// =============================================================================
// RuleHumptyOr  (ruleaction.cc:5341)
// =============================================================================

/// \brief Simplify masked pieces INT_ORed together:
/// `(V & ff00) | (V & 00ff) => V` (C++ `RuleHumptyOr`).  General form:
/// `(V & W) | (V & X) => V & (W|X)`.
pub struct RuleHumptyOr;

impl RuleHumptyOr {
    pub fn new() -> RuleHumptyOr {
        RuleHumptyOr
    }
}

impl Default for RuleHumptyOr {
    fn default() -> Self {
        RuleHumptyOr::new()
    }
}

impl Rule for RuleHumptyOr {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_OR]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleHumptyOr::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn1 = in_vn(data, op, 0);
        if !is_written(data, vn1) {
            return 0;
        }
        let vn2 = in_vn(data, op, 1);
        if !is_written(data, vn2) {
            return 0;
        }
        let and1 = def_of(data, vn1);
        if code(data, and1) != OpCode::CPUI_INT_AND {
            return 0;
        }
        let and2 = def_of(data, vn2);
        if code(data, and2) != OpCode::CPUI_INT_AND {
            return 0;
        }
        let mut a = in_vn(data, and1, 0);
        let mut b = in_vn(data, and1, 1);
        let mut c = in_vn(data, and2, 0);
        let d = in_vn(data, and2, 1);
        if a == c {
            c = d; // non-matching are b and d
        } else if a == d {
            // non-matching are b and c
        } else if b == c {
            // non-matching are a and d
            b = a;
            a = c;
            c = d;
        } else if b == d {
            // non-matching are a and c
            b = a;
            a = d;
        } else {
            return 0;
        }
        // Reaching here: a matches across both ANDs; b and c are the other params.
        // a is not free (>= two references).
        if is_constant(data, b) && is_constant(data, c) {
            let totalbits = offset_of(data, b) | offset_of(data, c);
            if totalbits == calc_mask(size_of(data, a)) {
                // All bits of a between the two sides. Convert to COPY
                set_opcode(data, op, OpCode::CPUI_COPY);
                data.op_remove_input(op, 1);
                data.op_set_input(op, a, 0).expect("RuleHumptyOr: opSetInput");
            } else {
                // Some bits, not all. Convert to an AND
                set_opcode(data, op, OpCode::CPUI_INT_AND);
                data.op_set_input(op, a, 0).expect("RuleHumptyOr: opSetInput");
                let asize = size_of(data, a);
                let newconst = data.new_constant(asize, totalbits);
                data.op_set_input(op, newconst, 1).expect("RuleHumptyOr: opSetInput");
            }
        } else {
            if !data.vbank().get(b).expect("RuleHumptyOr: stale b").is_heritage_known() {
                return 0;
            }
            if !data.vbank().get(c).expect("RuleHumptyOr: stale c").is_heritage_known() {
                return 0;
            }
            let a_mask = nzmask_of(data, a);
            // RuleAndDistribute would reverse us
            if (nzmask_of(data, b) & a_mask) == 0 {
                return 0;
            }
            if (nzmask_of(data, c) & a_mask) == 0 {
                return 0;
            }
            let opaddr = addr_of(data, op);
            let new_or_op = data.new_op(2, opaddr);
            set_opcode(data, new_or_op, OpCode::CPUI_INT_OR);
            let or_vn = data.new_unique_out_unlaned(size_of(data, a), new_or_op).expect("newUniqueOut");
            data.op_set_input(new_or_op, b, 0).expect("RuleHumptyOr: opSetInput");
            data.op_set_input(new_or_op, c, 1).expect("RuleHumptyOr: opSetInput");
            data.op_insert_before(new_or_op, op);
            data.op_set_input(op, a, 0).expect("RuleHumptyOr: opSetInput");
            data.op_set_input(op, or_vn, 1).expect("RuleHumptyOr: opSetInput");
            set_opcode(data, op, OpCode::CPUI_INT_AND);
        }
        1
    }
}

// =============================================================================
// RuleSwitchSingle  (ruleaction.cc:5424)
// =============================================================================

/// \brief Convert BRANCHIND with only one computed destination to a BRANCH
/// (C++ `RuleSwitchSingle`).
///
/// A labelled table on a single-out-edge BRANCHIND becomes a BRANCH to its
/// address. (kuna) A one-entry table over a computed value is left alone: table
/// recovery can keep only the entries its guards prove reachable, so one kept
/// entry is not proof of one destination.
pub struct RuleSwitchSingle;

impl RuleSwitchSingle {
    pub fn new() -> RuleSwitchSingle {
        RuleSwitchSingle
    }
}

impl Default for RuleSwitchSingle {
    fn default() -> Self {
        RuleSwitchSingle::new()
    }
}

impl Rule for RuleSwitchSingle {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_BRANCHIND]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleSwitchSingle::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let bb = match data.obank().get(op).expect("RuleSwitchSingle: stale op").get_parent() {
            Some(b) => b,
            None => return 0,
        };
        if data.bblocks_ref().block(bb).size_out() != 1 {
            return 0;
        }
        let Some(jt_idx) = data.find_jump_table_index(op) else { return 0 };
        let jt = data.get_jump_table(jt_idx as int4);
        let num = jt.num_entries();
        if num == 0 || !jt.is_labelled() {
            return 0;
        }
        let addr = jt.get_address_by_index(0);
        let constant_input = data.vbank().get(in_vn(data, op, 0)).expect("RuleSwitchSingle: stale input").is_constant();
        if num == 1 && !constant_input {
            return 0;
        }
        let allcasesmatch = num != 1 && (1..num).all(|i| jt.get_address_by_index(i) == addr);
        if num != 1 || !constant_input {
            let mut s = String::from("Switch with 1 destination removed at ");
            let _ = addr_of(data, op).print_raw(&mut s);
            if allcasesmatch {
                s.push_str(&format!(" : {num} cases all go to same destination"));
            }
            data.warning_header(&s);
        }
        set_opcode(data, op, OpCode::CPUI_BRANCH);
        let coderef = data.new_code_ref(&addr);
        data.op_set_input(op, coderef, 0).expect("RuleSwitchSingle: opSetInput");
        data.remove_jump_table(jt_idx);
        data.sblocks_clear();
        1
    }
}

// =============================================================================
// RuleCondNegate  (ruleaction.cc:5481)
// =============================================================================

/// \brief Flip conditions to match structuring cues (C++ `RuleCondNegate`).
///
/// Structuring assigns a preferred true/false meaning to branch directions; this
/// rule inserts a BOOL_NEGATE so the boolean calculation feeding a CBRANCH aligns.
///
/// STUB(W3-block): the body needs `Funcdata::opNormalizeFlip` and
/// `opFlipCondition` (the CBRANCH condition-flip block primitives) — not ported
/// to this wave's `Funcdata`.  The `isBooleanFlip` guard and the new-op shell are
/// transcribed; the two flip calls are routed to stub shims, so the BOOL_NEGATE
/// insertion path is reached but `opNormalizeFlip` always reports "no normalize"
/// and `opFlipCondition` is a no-op.  Recorded as a loss.
pub struct RuleCondNegate;

impl RuleCondNegate {
    pub fn new() -> RuleCondNegate {
        RuleCondNegate
    }
}

impl Default for RuleCondNegate {
    fn default() -> Self {
        RuleCondNegate::new()
    }
}

impl Rule for RuleCondNegate {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_CBRANCH]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains("analysis") {
            return None;
        }
        Some(Box::new(RuleCondNegate::new()))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if !data.obank().get(op).expect("RuleCondNegate: stale op").is_boolean_flip() {
            return 0;
        }
        if data.op_normalize_flip(op).expect("RuleCondNegate: opNormalizeFlip") {
            return 1;
        }

        let vn = in_vn(data, op, 1);
        let opaddr = addr_of(data, op);
        let newop = data.new_op(1, opaddr);
        set_opcode(data, newop, OpCode::CPUI_BOOL_NEGATE);
        let outvn = data.new_unique_out_unlaned(1, newop).expect("newUniqueOut"); // Flipped version of varnode
        data.op_set_input(newop, vn, 0).expect("RuleCondNegate: opSetInput");
        data.op_set_input(op, outvn, 1).expect("RuleCondNegate: opSetInput");
        data.op_insert_before(newop, op);
        // Flip meaning of condition
        //   NOTE: fallthru block is still same status (the flag toggle clears the
        //   boolean_flip so the rule does not re-fire — the oscillation fix).
        data.op_flip_condition(op);
        let _ = seqnum_of(data, op); // keep the op-read helper in scope (no-op)
        1
    }
}

// =============================================================================
// Registration (W8 reads this — C++ DEFINITION ORDER)
// =============================================================================

/// The [`RuleSpec`]s for every rule in this file, in C++ definition order
/// (`ruleaction.cc:4293`..`5526`).  W8 splices these into the matching-group
/// [`ActionPool`]s of `universalAction` (most into `"analysis"`;
/// `RuleLoadVarnode`/`RuleStoreVarnode` into `"stackvars"`).
pub fn specs() -> Vec<RuleSpec> {
    vec![
        // RuleLoadVarnode / RuleStoreVarnode register under "stackvars"
        // (coreaction.cc:5939-5940, actprop2), not "analysis".
        RuleSpec { group: "stackvars", ctor: || Box::new(RuleLoadVarnode::new()) },
        RuleSpec { group: "stackvars", ctor: || Box::new(RuleStoreVarnode::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSubExtComm::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSubCommute::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleConcatCommute::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleConcatZext::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleZextCommute::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleZextShiftZext::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleShiftAnd::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleConcatZero::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleConcatLeftShift::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSubZext::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSubCancel::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleShiftSub::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleHumptyDumpty::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleDumptyHump::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleHumptyOr::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSwitchSingle::new()) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleCondNegate::new()) },
    ]
}

#[cfg(test)]
mod tests;
