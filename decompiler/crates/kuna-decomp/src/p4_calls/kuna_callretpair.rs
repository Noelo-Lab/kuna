//! (kuna) Connect a two-register return at the CALL, whatever language produced
//! the callee.
//!
//! # The symptom
//!
//! A QuickJS interpreter built by plain `gcc -O2`. `JSValue` is
//! `{ JSValueUnion u; int64_t tag; }`, sixteen bytes, so the System V x86-64 ABI
//! returns it in `RAX:RDX` and the caller tests the tag register immediately:
//!
//! ```text
//! 0x9d9d8  CALL 0x875e0
//! 0x9d9dd  CMP  EDX,0x6          ; tag == JS_TAG_EXCEPTION
//! 0x9d9e6  MOV  R13,RAX          ; keep the payload
//! 0x9d9e9  MOV  R12,RDX
//! ```
//!
//! Ask kuna about the callee and it agrees there is a sixteen-byte return --
//! `undefined16 sub_875e0(int8,char *,int8,uint4)`. Ask it about the caller and
//! the same call has no output at all:
//!
//! ```text
//! int4 *v1;          // rax   <- declared, read five times, NEVER ASSIGNED
//! unsigned long v5;  // rdx   <- declared, read four times, NEVER ASSIGNED
//! sub_875e0(a0,a1,a2,1);
//! v4 = (int4)v5;
//! ```
//!
//! Every use of the returned value reads a variable with no definition anywhere
//! in the function, and the call that produced it looks like it was made for its
//! side effects.
//!
//! # What is missing
//!
//! Not the ABI decision, and not the recovery. The x86-64 cspec's
//! `<join_dual_class/>` output rule already describes this storage, and kuna
//! already puts two active output trials on the call. What drops them is the
//! consumer seam: `FuncCallSpecs::buildOutputFromTrials` (`fspec.cc:5777`)
//! handles one used output trial and upstream handles two, but kuna shipped the
//! multi-trial arm as a stub. The INDIRECT creations that stood for "the callee
//! wrote something here" survive untouched, which is what renders as a local the
//! function never assigns.
//!
//! [`crate::kuna_rustabi`] completed that arm, but gated it on the image being
//! rustc-produced. The completion is not Rust-specific and neither is the
//! evidence behind it: a sixteen-byte aggregate return is ordinary C on this
//! ABI, and `option rustabi auto` cannot see a GCC image at all. This option is
//! the same arm on the same classification with the language test dropped.
//!
//! # What the seam can prove
//!
//! [`crate::kuna_rustabi::classify_call_output_pair`] is the whole list, and it
//! is unchanged here: the model's output rule matched a justified,
//! non-overlapping register pair; the caller reads both halves out of the call;
//! and a bounded decode of the resolved callee did not refute it by proving the
//! payload register is never written. That last check is one-sided -- it can
//! refute a pair, never confirm one -- so forming the pair means *no
//! counter-example*, which is also the evidence upstream ships this arm on.
//!
//! # The gate
//!
//! `option callretpair on|off`, default **on**. `option rustabi auto|always`
//! still reaches the same arm, so a Rust image behaves as before whichever of
//! the two is set.
//!
//! # A caller that reads only part of the pair
//!
//! `unsigned hib(unsigned a) { return (unsigned char)(full(a) >> 32); }` is, on
//! 32-bit ARM, `bl full; uxtb r0,r1`: the caller reads `r1` and overwrites `r0`
//! unread, so the `r0` trial has no Varnode and only `r1` is active. No output
//! rule returns the second register of a pair without the first, so the model
//! uses nothing, and `r1` printed as a local nothing assigns beside a bare
//! `full(a0);`. i386 (`movzbl %dl,%eax` after the call, a one-byte `DL` trial
//! inside the `EDX:EAX` join entry) and a Cortex-M `uxtb r1,r1` next to a read
//! of `r0` are the same shape.
//!
//! [`build_partial_pair`] builds the call's output from the model instead of
//! from the bytes the caller names. A read trial the model left unused that
//! lies in a general-purpose register the model never returns a value in on
//! its own (`r1`, `EDX`, `$v1`, `RDX`, big-endian `r4`) names the pair that
//! register belongs to: the two-piece join entry holding it, or the
//! first-in-class register entry of its class beside it. The model is asked
//! whether it returns exactly those two full registers together, and in which
//! order, by deriving the output map over a probe holding just them. When it
//! does, the CALL gains that pair as its output and every read trial becomes a
//! `SUBPIECE` of it at its own byte offset. The printed shift names the half a
//! read takes, so the pair is formed only in the ABI's join order: a
//! big-endian pair waits for `option bejoin on`, since the first-register-low
//! join would print a read of the low word `r4` as the high word.
//!
//! The evidence is stricter than the two-trial arm's, because a read of the
//! second register alone is also what a value the callee leaves alone looks
//! like: gcc's `-fipa-ra` keeps a caller's pointer in `$v1` or `r1` across a
//! static callee it knows does not touch the register, also through the
//! `jalr $t9` a MIPS PIC call to a static function is. So the pair is formed
//! only when the bounded decode of the callee recorded a write to the register
//! the caller reads; an indirect call has no decoded callee and keeps the old
//! rendering. The decode is not the absence proof the two-trial arm vetoes
//! with, because on ARM and MIPS it never completes (a return's `setISAMode`,
//! a `jr ra`), so a positive write is the only callee fact it gives there. A
//! write is not a return value, though: a `void` helper's scratch register, an
//! `idiv`'s remainder in `EDX` beside an `int` result. Where the run has the
//! callee's own recovery (`decompile-all`'s callee-first pass files it; a
//! single-function, `--jobs`, narrowed or streamed run does not), that
//! recovery must return a value whose storage holds the register.
//! And the register must be read by the function itself
//! -- by an op other than a CALL, CALLIND or RETURN, looking through phis, the
//! PIECE return recovery joins a returned pair with and the no-op copies of a
//! return's mode switch -- because a later call's argument or the function's
//! own return trial is a read kuna has not yet decided is real (an x86-64
//! `RDX` a next call only appears to take as an argument is one). Only where live code
//! in a caller uses what the function returns ([`crate::kuna_liveresults`]) is that
//! decided.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::{FuncCallSpecs, ParamActive, ParamListStandard};
use crate::funcdata::Funcdata;

/// How many phis, PIECEs and injected copies [`read_by_the_function`] follows.
const READ_DEPTH: u32 = 8;

/// Give the call the model's two-register output when the caller reads part
/// of it the model would not return alone (see the module header).
///
/// Runs in `buildOutputFromTrials` after the output map is derived, while the
/// unused trials are still present. `trialvn` holds each trial's INDIRECT
/// creation, by original slot. Returns `false`, changing nothing, unless the
/// pair is built.
pub fn build_partial_pair(fc: &mut FuncCallSpecs, data: &mut Funcdata, trialvn: &[Option<VarnodeId>]) -> bool {
    if !fc.proto().has_model() {
        return false;
    }
    let mut reads: Vec<(Address, int4, VarnodeId, bool)> = Vec::new();
    {
        let active = fc.get_active_output();
        for i in 0..active.get_num_trials() {
            let t = active.get_trial(i);
            if let Some(Some(vn)) = trialvn.get((t.get_slot() - 1) as usize) {
                reads.push((t.get_address().clone(), t.get_size(), *vn, t.is_used()));
            }
        }
    }
    if reads.iter().filter(|r| r.3).count() > 1 {
        return false;
    }
    let op = fc.get_op();
    let killed: Vec<(Address, int4, VarnodeId, bool)> = killed_reads(data, op)
        .into_iter()
        .filter(|(_, _, vn)| !trialvn.contains(&Some(*vn)))
        .map(|(addr, size, vn)| (addr, size, vn, false))
        .collect();
    let Some(list) = fc.proto().model().output_list() else { return false };
    let Some((first, second)) =
        reads.iter().chain(&killed).filter(|r| !r.3).find_map(|r| pair_of(list, &r.0, r.1))
    else {
        return false;
    };
    let manager = data.get_arch().manage.clone();
    let mut probe = ParamActive::new(false);
    for (addr, size) in [&first, &second] {
        probe.register_trial(addr, *size);
    }
    for i in 0..2 {
        probe.get_trial_mut(i).mark_active();
    }
    if fc.proto().derive_output_map(&mut probe, &manager).is_err()
        || !(0..2).all(|i| probe.get_trial(i).is_used())
    {
        return false;
    }
    let order = crate::kuna_bejoin::call_join_order(data, &probe, Some(fc.get_entry_address()));
    if order != probe.join_pair_order() {
        return false;
    }
    let piece = |i: int4| (probe.get_trial(i).get_address().clone(), probe.get_trial(i).get_size());
    let ((lo_addr, lo_size), (hi_addr, mut hi_size)) = (piece(order.0), piece(order.1));
    // A callee can return only the low word of the second register, as a 48-bit value.
    if let Some(short) = returned_bytes(data, fc.get_entry_address(), &hi_addr).filter(|_| data.kuna_demanded_return()) {
        if 0 < short && short < hi_size && !hi_addr.is_big_endian() {
            hi_size = short;
        }
    }
    let high = (hi_addr.clone(), hi_size);
    let second = if second.0 == hi_addr { high } else { second };
    let offset = |addr: &Address, size: int4| {
        let lo = lo_addr.justified_contain(lo_size, addr, size, false);
        let hi = hi_addr.justified_contain(hi_size, addr, size, false);
        if lo >= 0 {
            Some(lo)
        } else {
            (hi >= 0).then_some(lo_size + hi)
        }
    };
    let Some(mut pieces) = reads
        .iter()
        .map(|(addr, size, vn, _)| offset(addr, *size).map(|off| (*vn, off)))
        .collect::<Option<Vec<(VarnodeId, int4)>>>()
    else {
        return false;
    };
    let killed: Vec<(Address, int4, VarnodeId, bool)> =
        killed.into_iter().filter(|(addr, size, _, _)| offset(addr, *size).is_some()).collect();
    pieces.extend(killed.iter().filter_map(|(addr, size, vn, _)| offset(addr, *size).map(|off| (*vn, off))));
    let orphans: Vec<&(Address, int4, VarnodeId, bool)> = reads.iter().chain(&killed).filter(|r| !r.3).collect();
    let read_regs: Vec<&(Address, int4)> = orphans
        .iter()
        .map(|(addr, size, _, _)| {
            if first.0.justified_contain(first.1, addr, *size, false) >= 0 { &first } else { &second }
        })
        .collect();
    let entry = fc.get_entry_address();
    let Some(callee) = data.kuna_callee_ret_writes(entry) else { return false };
    if !read_regs.iter().all(|reg| writes(callee, &reg.0, reg.1))
        || !callee_returns_cover(data, entry, &read_regs)
        || !(data.kuna_demanded_return() || read_by_the_function(data, orphans.iter().map(|r| r.2)))
    {
        return false;
    }
    let Some(call_addr) = data.obank().get(op).map(|o| o.get_addr().clone()) else { return false };
    let Some(joinaddr) =
        crate::kuna_rustabi::pair_join_address(data, &hi_addr, hi_size, &lo_addr, lo_size, &call_addr)
    else {
        return false;
    };
    let Ok(whole) = data.new_varnode_out(lo_size + hi_size, &joinaddr, op) else { return false };
    if let Some(v) = data.vbank_mut().get_mut(whole) {
        v.set_write_mask();
    }
    for (vn, off) in pieces {
        let indop = data.vbank().get(vn).and_then(|v| v.get_def());
        let sub = data.new_op(2, call_addr.clone());
        data.op_set_opcode_code(sub, OpCode::CPUI_SUBPIECE);
        let c = data.new_constant(4, off as u64);
        let _ = data.op_set_input(sub, whole, 0);
        let _ = data.op_set_input(sub, c, 1);
        let _ = data.op_set_output(sub, vn);
        data.op_insert_after(sub, op);
        if let Some(indop) = indop {
            data.op_destroy(indop);
        }
    }
    true
}

/// The read register values `callop` creates that are not output trials: the
/// INDIRECT creations just before it of a register the call kills, which
/// heritage plants without a trial when the range read is too narrow for any
/// output entry on its own (i386 `DL`, below the `EDX:EAX` entry's minimum).
fn killed_reads(data: &Funcdata, callop: OpId) -> Vec<(Address, int4, VarnodeId)> {
    let mut found = Vec::new();
    let mut cur = data.op_previous_op(callop);
    while let Some(io) = cur {
        let Some(o) = data.obank().get(io).filter(|o| o.code() == OpCode::CPUI_INDIRECT) else { break };
        let created = o.get_out().filter(|_| o.is_indirect_creation());
        if let Some((vn, v)) = created.and_then(|vn| data.vbank().get(vn).map(|v| (vn, v))) {
            let register = v.get_addr().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
            if register && v.num_descend() > 0 {
                found.push((v.get_addr().clone(), v.get_size(), vn));
            }
        }
        cur = data.op_previous_op(io);
    }
    found
}

/// The two registers of the model's general-purpose pair that `[addr, size)`
/// lies in, when it lies in a register the model never returns a value in on
/// its own: the pieces of a two-piece join entry, or a register entry that is
/// not first in its class together with the first-in-class entry of that class.
fn pair_of(list: &ParamListStandard, addr: &Address, size: int4) -> Option<((Address, int4), (Address, int4))> {
    let entries = list.get_entry();
    let general = |e: &crate::fspec::ParamEntry| e.get_type() == type_class::TYPECLASS_GENERAL;
    let register = |e: &crate::fspec::ParamEntry| (Address::new(e.get_space().clone(), e.get_base()), e.get_size());
    if entries
        .iter()
        .any(|e| e.get_join_record().is_none() && e.is_first_in_class() && e.justified_contain(addr, size) >= 0)
    {
        return None;
    }
    for e in entries.iter().filter(|e| general(e)) {
        if let Some(jr) = e.get_join_record() {
            if jr.num_pieces() == 2 && e.justified_contain(addr, size) >= 0 {
                let piece = |i| {
                    let p = jr.get_piece(i);
                    (p.get_addr(), p.size as int4)
                };
                return Some((piece(1), piece(0)));
            }
        } else if e.justified_contain(addr, size) >= 0 {
            let first = entries.iter().find(|f| {
                general(f) && f.get_join_record().is_none() && f.is_first_in_class() && f.get_group() + 1 == e.get_group()
            })?;
            return Some((register(first), register(e)));
        }
    }
    None
}

/// Does the callee's own last recovery, when this run has one (`decompile-all`
/// files it callee-first, [`crate::kuna_voidret::record`]), return a value
/// whose storage holds every register in `regs`? A callee recovered `void`, or
/// returning only its first register (an `int` whose `idiv` leaves the
/// remainder in `EDX`), does not hand the caller what it reads there.
fn callee_returns_cover(data: &Funcdata, entry: &Address, regs: &[&(Address, int4)]) -> bool {
    let Some(sp) = entry.get_space() else { return false };
    let k = (sp.get_index(), entry.get_offset());
    match data.kuna_callee_returns(k) {
        None => true,
        Some(crate::kuna_voidret::Returns::Void) => false,
        Some(_) => data.kuna_callee_return_storage(k).is_some_and(|(addr, size)| {
            let pieces: Vec<(Address, int4)> = if addr.is_join() {
                match data.get_arch().manage.find_join(addr.get_offset()) {
                    Ok(jr) => (0..jr.num_pieces()).map(|i| (jr.get_piece(i).get_addr(), jr.get_piece(i).size as int4)).collect(),
                    Err(_) => return false,
                }
            } else {
                vec![(addr.clone(), *size)]
            };
            regs.iter().all(|reg| pieces.iter().any(|(a, s)| a.justified_contain(*s, &reg.0, reg.1, false) >= 0))
        }),
    }
}

/// How much of the register at `addr` the callee entered at `entry` last returned.
fn returned_bytes(data: &Funcdata, entry: &Address, addr: &Address) -> Option<int4> {
    let (at, _) = data.kuna_callee_return_storage((entry.get_space()?.get_index(), entry.get_offset()))?;
    let join = data.get_arch().manage.find_join(at.is_join().then(|| at.get_offset())?).ok()?;
    (0..join.num_pieces()).map(|i| join.get_piece(i)).find(|p| p.get_addr() == *addr).map(|p| p.size as int4)
}

/// Did the decoded callee body write any byte of `[addr, addr+size)` on the
/// paths the bounded decode covered?
fn writes(w: &crate::kuna_rustabi::CalleeReturnWrites, addr: &Address, size: int4) -> bool {
    let Some(sp) = addr.get_space() else { return false };
    // In the space's own arithmetic, after the space check: a range at the top
    // of a 64-bit space does not pass `u64::MAX`.
    w.written_ranges().iter().any(|&(idx, off, sz)| {
        idx == sp.get_index() && sp.ranges_overlap(addr.get_offset(), size.max(0) as u64, off, sz.max(0) as u64)
    })
}

/// Does the function itself read any orphan? Search all roots breadth
/// first so a value's first visit always has the most remaining depth.
pub(crate) fn read_by_the_function(data: &Funcdata, roots: impl IntoIterator<Item = VarnodeId>) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut queue = Vec::new();
    for root in roots {
        if seen.insert(root) {
            queue.push((root, 0));
        }
    }
    let mut pos = 0;
    while let Some(&(vn, depth)) = queue.get(pos) {
        pos += 1;
        let Some(v) = data.vbank().get(vn) else { continue };
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            match o.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => continue,
                OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_PIECE => {}
                OpCode::CPUI_COPY if crate::kuna_passthrough::is_injected_noop(data, op) => {}
                _ => return true,
            }
            if depth < READ_DEPTH {
                if let Some(out) = o.get_out().filter(|&out| seen.insert(out)) {
                    queue.push((out, depth + 1));
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ArchContext;
    use kuna_base::space::{addrspace_flags, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
    use std::rc::Rc;

    /// A callee's write at the top of a 64-bit stack (the slot at -8) is
    /// compared in the space's arithmetic, without passing `u64::MAX`.
    #[test]
    fn a_write_at_the_top_of_a_stack_is_found() {
        let stack = Rc::new(AddrSpace::new(
            kuna_base::space::spacetype::IPTR_SPACEBASE,
            "stack",
            false,
            8,
            1,
            5,
            0,
            0,
            0,
        ));
        let top = 8u64.wrapping_neg();
        let w = crate::kuna_rustabi::CalleeReturnWrites::from_parts(vec![(5, top, 8)], Vec::new(), true);
        assert!(writes(&w, &Address::new(Rc::clone(&stack), top + 4), 4));
        assert!(!writes(&w, &Address::new(stack, 0), 8));
    }

    fn fixture() -> Funcdata {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1,
        ));
        m.insert_space(Rc::clone(&ram)).unwrap();
        m.set_default_code_space(2).unwrap();
        let arch = Rc::new(ArchContext::new(m));
        Funcdata::new("f", "f", arch, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap()
    }

    #[test]
    fn shared_return_paths_use_the_shortest_depth_and_ignore_cycles() {
        let mut fd = fixture();
        let start = fd.new_op(1, fd.get_address().clone());
        fd.op_set_opcode_code(start, OpCode::CPUI_MULTIEQUAL);
        let root = fd.new_unique_out(4, start).unwrap();
        let mut nodes = vec![root];
        for _ in 0..=READ_DEPTH {
            let phi = fd.new_op(16, fd.get_address().clone());
            fd.op_set_opcode_code(phi, OpCode::CPUI_MULTIEQUAL);
            for slot in 0..16 {
                fd.op_set_input(phi, *nodes.last().unwrap(), slot).unwrap();
            }
            nodes.push(fd.new_unique_out(4, phi).unwrap());
        }
        let tail = *nodes.last().unwrap();
        fd.op_set_input(start, tail, 0).unwrap();
        for code in [OpCode::CPUI_CALL, OpCode::CPUI_CALLIND, OpCode::CPUI_RETURN] {
            let op = fd.new_op(1, fd.get_address().clone());
            fd.op_set_opcode_code(op, code);
            fd.op_set_input(op, nodes[1], 0).unwrap();
        }
        assert!(!read_by_the_function(&fd, [root, tail]));
        let read = fd.new_op(1, fd.get_address().clone());
        fd.op_set_opcode_code(read, OpCode::CPUI_COPY);
        fd.op_set_input(read, tail, 0).unwrap();
        fd.new_unique_out(4, read).unwrap();
        assert!(!read_by_the_function(&fd, [root]));
        assert!(read_by_the_function(&fd, [root, nodes[1]]));
        assert!(read_by_the_function(&fd, [nodes[1], root, nodes[1]]));
    }
}
