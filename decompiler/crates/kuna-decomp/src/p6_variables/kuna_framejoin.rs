//! (kuna) Frame addresses behind a join of the stack pointer with another value.
//!
//! A Carmel function can be entered with a load of `sp` still in flight. Every
//! frame address then starts from a join of the entry `sp` with the loaded
//! value, and `join - 2` names no frame slot on either path. Take the offset
//! before the join instead: `join(sp - 2, loaded - 2)`. The first input is an
//! ordinary frame slot again, the others stay addresses the caller supplied.
//!
//! Runs only where the compiler spec makes the word at the entry stack pointer
//! a local, since the entry `sp` itself becomes the address of that local. A
//! register holding an earlier `sp` must reach the same join. A loop must
//! restore the same depth on every backedge. A copy or cast between two joins, or
//! between a join and its offset, does not end the search.
//!
//! A callee-saved register's save slot is no local in upstream's layout. A push can
//! still be in flight where its address joins the ones of other writes, and one
//! store then finishes either. The address is in the C and the slot has to be an
//! object, so [`address_joins`] keeps it in the layout.
//!
//! The two words above the entry `sp` are the return address the caller saved.
//! A resolved address of them stays what it is, without an invented object:
//! the caller of the exported C saves another address there. Say so instead.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::error::KunaResult;
use kuna_base::space::AddrSpace;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::database::TranslateAccess;
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;

/// Joins one address may pass through.
const MAX_JOINS: usize = 32;

struct Frame {
    sp: VarnodeId,
    size: int4,
    slots: BTreeMap<u64, VarnodeId>,
    joined: BTreeMap<(VarnodeId, u64), VarnodeId>,
}

/// Is the word at the entry stack pointer a local of this function?
fn entry_word_is_local(data: &Funcdata, space: &Rc<AddrSpace>) -> bool {
    let proto = data.get_func_proto();
    space.stack_grows_negative()
        && proto.has_model()
        && proto.get_local_range().in_range(&Address::new(Rc::clone(space), 0), 1)
}

fn def(data: &Funcdata, vn: VarnodeId, code: OpCode) -> Option<OpId> {
    let op = data.vbank().get(vn)?.get_def()?;
    (data.obank().get(op)?.code() == code).then_some(op)
}

fn copied(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let op = def(data, vn, OpCode::CPUI_COPY).or_else(|| def(data, vn, OpCode::CPUI_CAST))?;
    data.obank().get(op)?.get_in(0)
}

/// The value that `vn` copies or casts.
fn settled(data: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    while let Some(input) = copied(data, vn) {
        vn = input;
    }
    vn
}

/// Every op that reads `vn`, itself or through copies and casts, with the
/// Varnode it reads.
fn readers(data: &Funcdata, vn: VarnodeId) -> Vec<(VarnodeId, OpId)> {
    let mut out = Vec::new();
    let mut todo = vec![vn];
    while let Some(vn) = todo.pop() {
        let Some(v) = data.vbank().get(vn) else { continue };
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            match (o.code(), o.get_out()) {
                (OpCode::CPUI_COPY | OpCode::CPUI_CAST, Some(copy)) => todo.push(copy),
                _ => out.push((vn, op)),
            }
        }
    }
    out
}

/// The base and constant of `base + constant`.
fn sum(data: &Funcdata, op: OpId) -> Option<(VarnodeId, u64)> {
    let o = data.obank().get(op)?;
    if !matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB) {
        return None;
    }
    let constant = data.vbank().get(o.get_in(1)?).filter(|v| v.is_constant())?;
    Some((o.get_in(0)?, constant.get_offset()))
}

impl Frame {
    fn delayed(data: &Funcdata, vn: VarnodeId) -> Option<bool> {
        let v = data.vbank().get(vn)?;
        let name = data.get_arch().get_register_name(v.get_space(), v.get_offset(), v.get_size());
        Some(matches!(name.as_str(), "pendingSp" | "olderSp" | "landedSp" | "heldSp" | "priorSp" | "landedNow"))
    }

    /// The constant distance of `vn` from the entry stack pointer.
    fn offset(&self, data: &Funcdata, vn: VarnodeId) -> Option<u64> {
        let (mut vn, mut distance) = (settled(data, vn), 0u64);
        while vn != self.sp {
            let (base, constant) = sum(data, data.vbank().get(vn)?.get_def()?)?;
            distance = distance.wrapping_add(constant);
            vn = settled(data, base);
        }
        Some(distance & calc_mask(self.size))
    }

    /// One path already comes from the frame. Does another come from the
    /// caller's delayed stack pointer? Leave loops and large join trees alone.
    /// `known` has the answer for the joins already seen, which paths share.
    fn joins_pending(
        data: &Funcdata, vn: VarnodeId, path: &mut Vec<VarnodeId>, known: &mut BTreeMap<VarnodeId, bool>, budget: &mut usize, entry: bool,
    ) -> Option<bool> {
        // A previous round may have added an offset to the saved pointer.
        let mut vn = vn;
        loop {
            let v = data.vbank().get(vn)?;
            if Self::delayed(data, vn)? {
                return Some(true);
            }
            let Some(op) = v.get_def() else { return Some(false) };
            let o = data.obank().get(op)?;
            match o.code() {
                OpCode::CPUI_MULTIEQUAL => break,
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => vn = o.get_in(0)?,
                _ => match sum(data, op) {
                    Some((base, _)) => vn = base,
                    None => return Some(false),
                },
            }
            // At the entry word, count joins only. Otherwise the walk may
            // leave a negative index on a pointer to a single local.
            if !entry {
                *budget = budget.checked_sub(1)?;
            }
        }
        let op = data.vbank().get(vn)?.get_def()?;
        if path.contains(&vn) {
            return None;
        }
        if let Some(&found) = known.get(&vn) {
            return Some(found);
        }
        *budget = budget.checked_sub(1)?;
        path.push(vn);
        let mut found = false;
        for slot in 0..data.obank().get(op)?.num_input() {
            found |= Self::joins_pending(data, data.obank().get(op)?.get_in(slot)?, path, known, budget, entry)?;
        }
        path.pop();
        known.insert(vn, found);
        Some(found)
    }

    /// The address `distance` from the entry stack pointer.
    fn slot(&mut self, data: &mut Funcdata, distance: u64) -> KunaResult<VarnodeId> {
        if let Some(&vn) = self.slots.get(&distance) {
            return Ok(vn);
        }
        let op = data.new_op(2, data.get_address().clone());
        data.op_set_opcode_code(op, OpCode::CPUI_PTRSUB);
        let out = data.new_unique_out(self.size, op)?;
        let constant = data.new_constant(self.size, distance);
        data.op_set_input(op, self.sp, 0)?;
        data.op_set_input(op, constant, 1)?;
        let entry = data.bblocks_get_block(0);
        data.op_insert_begin(op, entry);
        self.slots.insert(distance, out);
        Ok(out)
    }

    fn new_join(&mut self, data: &mut Funcdata, vn: VarnodeId, constant: u64, at: Address, count: usize)
        -> KunaResult<(OpId, VarnodeId)>
    {
        let phi = data.new_op(count as int4, at);
        data.op_set_opcode_code(phi, OpCode::CPUI_MULTIEQUAL);
        let result = data.new_unique_out(self.size, phi)?;
        self.joined.insert((vn, constant), result);
        Ok((phi, result))
    }

    /// The frame proof treats a delayed SP as an independent input. Look
    /// through it only when the joins behind it form a small acyclic graph.
    fn acyclic(data: &Funcdata, vn: VarnodeId, seen: &mut BTreeMap<VarnodeId, bool>) -> bool {
        let vn = settled(data, vn);
        let Some(join) = def(data, vn, OpCode::CPUI_MULTIEQUAL) else { return true };
        if let Some(&done) = seen.get(&vn) { return done; }
        if seen.len() == MAX_JOINS { return false; }
        seen.insert(vn, false);
        let op = data.obank().get(join).unwrap();
        if !(0..op.num_input()).all(|i| op.get_in(i).is_some_and(|v| Self::acyclic(data, v, seen))) {
            return false;
        }
        seen.insert(vn, true);
        true
    }

    /// `vn + constant`, with the sum taken on each path into the joins behind it.
    fn plus(&mut self, data: &mut Funcdata, vn: VarnodeId, constant: u64, cycle: bool) -> KunaResult<Option<VarnodeId>> {
        if let Some(distance) = self.offset(data, vn) {
            return self.slot(data, distance.wrapping_add(constant) & calc_mask(self.size)).map(Some);
        }
        let mut vn = vn;
        loop {
            if !cycle && Self::delayed(data, vn) == Some(true) && !Self::acyclic(data, vn, &mut BTreeMap::new()) {
                return Ok(None);
            }
            let Some(input) = copied(data, vn) else { break };
            vn = input;
        }
        if let Some(&made) = self.joined.get(&(vn, constant)) {
            return Ok(Some(made));
        }
        if cycle {
            if constant == 0 { return Ok(Some(vn)); }
            if Self::delayed(data, vn) == Some(true) { return Ok(None); }
            if let Some((base, step)) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|op| sum(data, op)) {
                return self.plus(data, base, constant.wrapping_add(step) & calc_mask(self.size), true);
            }
        }
        let Some(join) = def(data, vn, OpCode::CPUI_MULTIEQUAL) else { return Ok(None) };
        let (Some(inputs), Some(block), at) = ({
            let o = data.obank().get(join).unwrap();
            ((0..o.num_input()).map(|i| o.get_in(i)).collect::<Option<Vec<_>>>(), o.get_parent(), o.get_addr().clone())
        }) else {
            return Ok(None);
        };
        // A balanced backedge asks for the same join at the same offset.
        // Give it a result before visiting any of the incoming edges.
        let reserved = if cycle { Some(self.new_join(data, vn, constant, at.clone(), inputs.len())?) } else { None };
        let mut inputs = inputs;
        for (i, input) in inputs.iter_mut().enumerate() {
            let original = *input;
            let made = match self.plus(data, original, constant, cycle)? {
                Some(made) => made,
                None => {
                    let op = data.new_op(2, at.clone());
                    data.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
                    let out = data.new_unique_out(self.size, op)?;
                    let distance = data.new_constant(self.size, constant);
                    data.op_set_input(op, original, 0)?;
                    data.op_set_input(op, distance, 1)?;
                    let from = data.bblocks_ref().block(block).get_in(i as int4);
                    data.op_insert_end(op, from);
                    out
                }
            };
            *input = made;
        }
        let (phi, result) = match reserved {
            Some(join) => join,
            None => self.new_join(data, vn, constant, at, inputs.len())?,
        };
        for (i, made) in inputs.into_iter().enumerate() {
            data.op_set_input(phi, made, i as int4)?;
        }
        data.op_insert_begin(phi, block);
        Ok(Some(result))
    }

    /// Would leaving this sum in place step from a pointer below entry sp
    /// onto the free entry word? No C array can span that boundary.
    fn reaches_entry(&self, data: &Funcdata, vn: VarnodeId) -> bool {
        for (read, op) in readers(data, vn) {
            let Some((_, delta)) = sum(data, op).filter(|&(base, _)| base == read) else { continue };
            let mask = calc_mask(self.size);
            if delta == 0 || delta > mask / 2 { continue; }
            let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else { continue };
            if !readers(data, out).into_iter().any(|(ptr, op)| {
                data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_LOAD && o.get_in(1) == Some(ptr))
            }) {
                continue;
            }
            let mut todo = vec![vn];
            let mut seen = BTreeSet::new();
            while let Some(value) = todo.pop() {
                let value = settled(data, value);
                if !seen.insert(value) { continue; }
                if let Some(join) = def(data, value, OpCode::CPUI_MULTIEQUAL).and_then(|op| data.obank().get(op)) {
                    todo.extend((0..join.num_input()).filter_map(|i| join.get_in(i)));
                } else if self.offset(data, value) == Some(delta.wrapping_neg() & mask) {
                    return true;
                }
            }
        }
        false
    }

    /// A push and its matching pop can span a loop. Every path from a join
    /// back to itself must have zero displacement, or each iteration would
    /// need a different slot. An alternate SP supplied by a delayed load is
    /// an independent base, not a displacement of the local frame.
    fn balanced(&self, data: &Funcdata, root: VarnodeId) -> Option<BTreeSet<VarnodeId>> {
        let mask = calc_mask(self.size);
        let mut todo = vec![(root, 0_u64)];
        let mut offsets = BTreeMap::new();
        let mut joins = BTreeSet::new();
        let (mut entry, mut pending, mut cycle) = (false, false, false);
        while let Some((vn, offset)) = todo.pop() {
            let vn = settled(data, vn);
            if vn == self.sp {
                if offset != 0 { return None; }
                entry = true;
                continue;
            }
            let v = data.vbank().get(vn)?;
            if v.is_constant() { continue; }
            if let Some(prior) = offsets.insert(vn, offset) {
                if prior != offset { return None; }
                cycle |= vn == root;
                continue;
            }
            if offsets.len() > MAX_JOINS { return None; }
            if Self::delayed(data, vn)? {
                pending = true;
                continue;
            }
            let op = v.get_def()?;
            if let Some((base, step)) = sum(data, op) {
                todo.push((base, offset.wrapping_add(step) & mask));
            } else {
                let o = data.obank().get(op)?;
                if o.code() != OpCode::CPUI_MULTIEQUAL { return None; }
                joins.insert(vn);
                for i in 0..o.num_input() { todo.push((o.get_in(i)?, offset)); }
            }
        }
        (entry && pending && cycle).then_some(joins)
    }

    /// The joins that a frame address reaches, through other joins too.
    fn reached(&self, data: &Funcdata) -> (BTreeSet<VarnodeId>, BTreeSet<VarnodeId>) {
        let mut todo = vec![self.sp];
        let mut out = BTreeSet::new();
        // An address equal to entry sp cannot share an array with the
        // negative offsets below it. Tag joins that can select that address,
        // even if another input reached the join first.
        let mut entry_joins = BTreeSet::new();
        while let Some(vn) = todo.pop() {
            let entry = vn == self.sp || self.slots.get(&0) == Some(&vn) || entry_joins.contains(&vn);
            for (read, op) in readers(data, vn) {
                let Some(o) = data.obank().get(op) else { continue };
                let Some(made) = o.get_out() else { continue };
                if o.code() == OpCode::CPUI_MULTIEQUAL {
                    let newly_tagged = entry && entry_joins.insert(made);
                    if out.insert(made) || newly_tagged {
                        todo.push(made);
                    }
                } else if !out.contains(&vn) && sum(data, op).is_some_and(|(base, _)| base == read) {
                    // A sum on a join becomes another join before it is followed.
                    todo.push(made);
                }
            }
        }
        let mut loops = BTreeSet::new();
        out.retain(|&vn| {
            let mut budget = MAX_JOINS;
            let entry = entry_joins.contains(&vn) || self.reaches_entry(data, vn);
            let pending = Self::joins_pending(data, vn, &mut Vec::new(), &mut BTreeMap::new(), &mut budget, entry);
            if entry && pending.is_none() {
                if let Some(joins) = self.balanced(data, vn) { loops.extend(joins); }
            }
            pending == Some(true)
        });
        out.extend(&loops);
        (out, loops)
    }

    /// Does every use of `join` take its value unchanged, through later joins
    /// and loops too? Arithmetic would step off the local at the entry stack
    /// pointer.
    fn keeps_word(data: &Funcdata, join: OpId) -> bool {
        let mut todo = vec![join];
        let mut seen = BTreeSet::from([join]);
        while let Some(op) = todo.pop() {
            let Some(vn) = data.obank().get(op).and_then(|o| o.get_out()) else { continue };
            for (_, op) in readers(data, vn) {
                match data.obank().get(op).map(|o| o.code()) {
                    Some(OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB) => return false,
                    Some(OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT) if seen.insert(op) => todo.push(op),
                    _ => {}
                }
            }
        }
        true
    }

    /// Take every sum of such a join and a constant ahead of the join, then
    /// name the entry stack pointer where a join takes it unchanged.
    fn resolve(&mut self, data: &mut Funcdata) -> KunaResult<bool> {
        let mut resolved = false;
        // A resolved sum can itself reach another join. Each round takes one step.
        for _ in 0..MAX_JOINS {
            let mut changed = false;
            let (reached, loops) = self.reached(data);
            for vn in reached {
                for (read, op) in readers(data, vn) {
                    let Some((base, constant)) = sum(data, op).filter(|&(base, _)| base == read) else { continue };
                    if data.obank().get(op).is_none_or(|o| o.code() != OpCode::CPUI_INT_ADD) {
                        continue;
                    }
                    if let Some(made) = self.plus(data, base, constant, loops.contains(&vn))? {
                        data.op_set_input(op, made, 0)?;
                        data.op_remove_input(op, 1);
                        data.op_set_opcode_code(op, OpCode::CPUI_COPY);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
            resolved = true;
        }
        for (_, op) in readers(data, self.sp) {
            if data.obank().get(op).is_none_or(|o| o.code() != OpCode::CPUI_MULTIEQUAL) || !Self::keeps_word(data, op) {
                continue;
            }
            for i in 0..data.obank().get(op).map_or(0, |o| o.num_input()) {
                if data.obank().get(op).and_then(|o| o.get_in(i)).is_some_and(|v| settled(data, v) == self.sp) {
                    let entry = self.slot(data, 0)?;
                    data.op_set_input(op, entry, i)?;
                    resolved = true;
                }
            }
        }
        Ok(resolved)
    }
}

/// Do not turn `join(sp + k, pendingSp + k)` back into `join(sp, pendingSp) + k`.
/// Frame recovery distributes that offset again on the next pass. A slot whose
/// PTRSUB becomes an INT_ADD during type recovery is still a frame address.
pub(crate) fn keeps_offset(data: &Funcdata, left: OpId, right: OpId) -> bool {
    if !data.has_type_recovery_started() || !data.get_arch().private_registers {
        return false;
    }
    let (Some((a, offset)), Some((b, other))) = (sum(data, left), sum(data, right)) else { return false };
    if offset != other {
        return false;
    }
    let Some(space) = data.get_arch().manage().get_stack_space() else { return false };
    let Some(sp) = data.find_spacebase_input(space) else { return false };
    let pending = if a == sp { b } else if b == sp { a } else { return false };
    let mut budget = MAX_JOINS;
    entry_word_is_local(data, space)
        && Frame::joins_pending(data, pending, &mut Vec::new(), &mut BTreeMap::new(), &mut budget, offset == 0) == Some(true)
}

/// Resolve every sum of such a join and a constant, then the entry stack
/// pointer itself where a join takes it unchanged. True if anything changed.
pub(crate) fn resolve(data: &mut Funcdata, space: &Rc<AddrSpace>) -> KunaResult<bool> {
    if !data.get_arch().private_registers || !data.has_type_recovery_started() || !entry_word_is_local(data, space) {
        return Ok(false);
    }
    let Some(sp) = data.find_spacebase_input(space) else { return Ok(false) };
    let Some(size) = data.vbank().get(sp).map(|v| v.get_size()) else { return Ok(false) };
    let mut frame = Frame { sp, size, slots: BTreeMap::new(), joined: BTreeMap::new() };
    let resolved = frame.resolve(data)?;
    let unit = space.get_word_size() as u64;
    let link = frame.slots.keys().any(|&distance| {
        let at = Address::new(Rc::clone(space), space.wrap_offset(distance.wrapping_mul(unit)));
        data.get_func_proto().has_effect(&at, 1) == effect_type::RETURN_ADDRESS
    });
    if link {
        data.warning_header("Uses the return address its caller saved. The C has no object for it.");
    }
    Ok(resolved)
}

/// The joins and accesses that take the frame address unchanged, by Varnode.
pub(super) fn uses(data: &Funcdata, address: VarnodeId) -> Vec<(VarnodeId, OpId)> {
    let mut seen = BTreeSet::from([address]);
    let mut todo = vec![address];
    let mut out = Vec::new();
    while let Some(vn) = todo.pop() {
        for (read, op) in readers(data, vn) {
            out.push((read, op));
            let join = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL);
            if let Some(made) = join.and_then(|o| o.get_out()).filter(|&made| seen.insert(made)) {
                todo.push(made);
            }
        }
    }
    out
}

/// The addresses at a constant distance from the entry stack pointer, with that
/// distance in bytes. Type recovery has yet to make a `PTRSUB` of the early ones.
pub(super) fn addresses(data: &Funcdata, space: &Rc<AddrSpace>) -> Vec<(u64, VarnodeId)> {
    if !data.get_arch().private_registers || !entry_word_is_local(data, space) {
        return Vec::new();
    }
    let Some(sp) = data.find_spacebase_input(space) else { return Vec::new() };
    let unit = space.get_word_size() as u64;
    let mut out = vec![(0, sp)];
    let mut todo = vec![(0u64, sp)];
    while let Some((distance, vn)) = todo.pop() {
        for (read, op) in readers(data, vn) {
            let Some((_, constant)) = sum(data, op).filter(|&(base, _)| base == read) else { continue };
            let Some(made) = data.obank().get(op).and_then(|o| o.get_out()) else { continue };
            let distance = distance.wrapping_add(constant);
            out.push((space.wrap_offset(distance.wrapping_mul(unit)), made));
            todo.push((distance, made));
        }
    }
    out
}

/// A pop through `join(sp - 1, pendingSp) + 1` can still read the saved
/// entry word. Steps on either side of a join can cancel. Once the store
/// becomes a COPY, SSA has no edge to that load.
pub(crate) fn joined_reload(data: &Funcdata, store: OpId, space: &Rc<AddrSpace>, offset: u64, size: int4) -> bool {
    if offset != 0 || size != space.get_word_size() as int4 || !data.get_arch().private_registers {
        return false;
    }
    let Some(ram) = space.get_contain() else { return false };
    let loads = |pointer, load| {
        accessed_space(data, pointer, load) == Some(ram.get_index() as u64)
            && data.obank().get(load).and_then(|o| o.get_out()).and_then(|out| data.vbank().get(out))
                .is_some_and(|v| v.get_size() == size)
            && precedes(data, store, load)
    };
    let mut todo = Vec::new();
    let mut visited = BTreeSet::new();
    for (at, base) in addresses(data, space) {
        for (_, op) in readers(data, base) {
            if let Some(out) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL).and_then(|o| o.get_out()) {
                if visited.insert((at, out)) { todo.push((at, out)); }
            }
        }
    }
    while let Some((at, ptr)) = todo.pop() {
        for (read, op) in readers(data, ptr) {
            if at == offset && loads(read, op) { return true; }
            let Some(o) = data.obank().get(op) else { continue };
            let Some(out) = o.get_out() else { continue };
            let next = if o.code() == OpCode::CPUI_MULTIEQUAL {
                at
            } else if let Some((_, delta)) = sum(data, op).filter(|&(base, _)| base == read) {
                space.wrap_offset(at.wrapping_add(delta.wrapping_mul(size as u64)))
            } else {
                continue;
            };
            // A loop can reach the same pointer at a new displacement
            // every turn. Keep the save if the walk cannot rule out a load.
            if visited.len() >= 512 { return true; }
            if visited.insert((next, out)) { todo.push((next, out)); }
        }
    }
    false
}

/// Does a join take the address of a word in `[offset, offset+size)` of the frame?
/// Such a word is an object in the C, whatever is saved there.
pub(crate) fn address_joins(data: &Funcdata, space: &Rc<AddrSpace>, offset: u64, size: int4) -> bool {
    addresses(data, space).into_iter().any(|(at, address)| {
        at.wrapping_sub(offset) < size as u64
            && uses(data, address).iter().any(|&(_, op)| {
                data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_MULTIEQUAL)
            })
    })
}

/// The offsets of the frame addresses `bases` that a pointer walk starts from: a join
/// takes the address, and arithmetic on the joined pointer steps on from there.
///
/// With the offsets ahead of the join, each word that such a walk can start at has an
/// address of its own. The walk still crosses from one into the next.
pub(crate) fn walked(data: &Funcdata, bases: impl IntoIterator<Item = (u64, VarnodeId)>) -> BTreeSet<u64> {
    if !data.get_arch().private_registers {
        return BTreeSet::new();
    }
    let steps = |base: VarnodeId| {
        uses(data, base).into_iter().any(|(read, op)| {
            settled(data, read) != settled(data, base)
                && data.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD))
        })
    };
    bases.into_iter().filter(|&(_, base)| steps(base)).map(|(offset, _)| offset).collect()
}

/// Does `first` run before `second` whenever `second` does?
fn precedes(data: &Funcdata, first: OpId, second: OpId) -> bool {
    let at = |op| data.obank().get(op).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())));
    let (Some((block, order)), Some((other, later))) = (at(first), at(second)) else { return false };
    if block == other { order < later } else { data.bblocks_ref().dominates(block, Some(other)) }
}

/// The LOAD or STORE `op` through `pointer`, as the space it accesses.
fn accessed_space(data: &Funcdata, pointer: VarnodeId, op: OpId) -> Option<u64> {
    let o = data.obank().get(op).filter(|o| matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE))?;
    (o.get_in(1) == Some(pointer)).then_some(data.vbank().get(o.get_in(0)?)?.get_offset())
}

/// Is `amount` the shift that the mode of the data moves gives a stored word,
/// `(ecfg >> 5) & 1`? It is none in the ordinary mode. Another shift makes a number
/// of an address.
fn is_move_mode(data: &Funcdata, amount: VarnodeId) -> bool {
    let operand = |vn, code, constant| {
        let o = data.obank().get(def(data, settled(data, vn), code)?)?;
        let by = data.vbank().get(o.get_in(1)?)?;
        (by.is_constant() && by.get_offset() == constant).then_some(o.get_in(0)?)
    };
    operand(amount, OpCode::CPUI_INT_AND, 1)
        .and_then(|bit| operand(bit, OpCode::CPUI_INT_RIGHT, 5))
        .and_then(|mode| data.vbank().get(settled(data, mode)))
        .is_some_and(|v| data.get_arch().get_register_name(v.get_space(), v.get_offset(), v.get_size()) == "ecfg")
}

/// The pointers that read back what `store` wrote: loads of the same word through the
/// same pointer that run after it, without another store there in between.
fn read_back(data: &Funcdata, store: OpId) -> Vec<VarnodeId> {
    let operand = |slot| data.obank().get(store).and_then(|o| o.get_in(slot));
    let (Some(pointer), Some(value)) = (operand(1), operand(2)) else { return Vec::new() };
    let size = |vn| data.vbank().get(vn).map(|v| v.get_size());
    let space = accessed_space(data, pointer, store);
    let later: Vec<_> = readers(data, settled(data, pointer))
        .into_iter()
        .filter(|&(vn, op)| accessed_space(data, vn, op) == space && precedes(data, store, op))
        .filter_map(|(_, op)| Some((op, data.obank().get(op)?.get_out())))
        .collect();
    let replaced = |load| later.iter().any(|&(op, out)| out.is_none() && precedes(data, op, load));
    later
        .iter()
        .filter_map(|&(op, out)| out.filter(|&out| size(out) == size(value) && !replaced(op)))
        .collect()
}

/// How far an access reaches from a frame address after a join or a round
/// trip through memory. Either can hide the connection to the original slot.
fn accessed_extent(data: &Funcdata, base: VarnodeId, unit: u64) -> (u64, u64) {
    let get = |op: OpId| data.obank().get(op);
    let stored = |&(vn, op): &(VarnodeId, OpId)| get(op).is_some_and(|o| o.code() == OpCode::CPUI_STORE && o.get_in(2) == Some(vn));
    let mut preceding = BTreeSet::new();
    let mut end = 0;
    let mut measure = |space, vn, op| {
        // A merged long access can cover a second element even at offset zero.
        let width = |vn, op| {
            if accessed_space(data, vn, op) != Some(space) { return 0; }
            get(op).and_then(|o| o.get_out().or_else(|| o.get_in(2)))
                .and_then(|id| data.vbank().get(id)).map_or(0, |v| v.get_size() as u64)
        };
        end = end.max(width(vn, op));
        let Some(o) = get(op).filter(|o| o.get_in(0) == Some(vn)) else { return };
        let (Some(step), Some(out)) = (step(data, op), o.get_out()) else { return };
        for (pointer, access) in readers(data, out) {
            let size = width(pointer, access);
            if step < 0 {
                if size == unit {
                    let pointer = settled(data, vn);
                    let depth = step.unsigned_abs();
                    if depth != 1 || readers(data, pointer).into_iter().any(|(v, use_op)| width(v, use_op) == unit) {
                        preceding.insert((pointer, depth));
                    }
                }
            } else if size != 0 {
                end = end.max(step as u64 * unit + size);
            }
        }
    };
    let ram = data.get_arch().manage().get_default_data_space().map(|s| s.get_index() as u64);
    let mut stores = Vec::new();
    for (vn, op) in uses(data, base) {
        let Some(o) = get(op) else { continue };
        if matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB)
            && settled(data, vn) != settled(data, base)
        {
            if let Some(space) = ram { measure(space, vn, op); }
            continue;
        }
        if stored(&(vn, op)) {
            stores.push(op);
        } else if matches!(o.code(), OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_SRIGHT)
            && o.get_in(0) == Some(vn)
            && o.get_in(1).is_some_and(|amount| is_move_mode(data, amount))
        {
            stores.extend(o.get_out().into_iter().flat_map(|out| readers(data, out)).filter(|r| stored(r)).map(|r| r.1));
        }
    }
    for store in stores {
        let Some(space) = get(store).and_then(|o| accessed_space(data, o.get_in(1)?, store)) else { continue };
        for (vn, op) in read_back(data, store).into_iter().flat_map(|pointer| readers(data, pointer)) {
            measure(space, vn, op);
        }
    }
    // Count the consecutive words separately for each pointer. A hole
    // can hold an unrelated local, even if another join accesses it.
    let mut back = 0;
    let mut last = None;
    for (pointer, depth) in preceding {
        if depth == 1 || last == Some((pointer, depth - 1)) {
            last = Some((pointer, depth));
            back = back.max(depth * unit);
        }
    }
    (back, end)
}

/// The signed displacement in addressable words, including a PTRADD scale.
fn step(data: &Funcdata, op: OpId) -> Option<i64> {
    let o = data.obank().get(op)?;
    let constant = |slot| data.vbank().get(o.get_in(slot)?).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let mask = calc_mask(data.vbank().get(o.get_in(0)?)?.get_size());
    let step = mask & match o.code() {
        OpCode::CPUI_PTRADD => constant(1)?.wrapping_mul(constant(2)?),
        _ => sum(data, op)?.1,
    };
    Some(if step > mask >> 1 { (step | !mask) as i64 } else { step as i64 })
}

/// Return the start and last index of the frame array, if any. A joined
/// pointer can name the interior of a sequence stored in descending order.
/// Neither the entry word nor the positive side of SP belongs to the array.
pub(crate) fn array_range(
    data: &Funcdata, space: &Rc<AddrSpace>, base: VarnodeId, offset: u64, elem: u64, walked: &BTreeSet<u64>,
) -> Option<(u64, int4)> {
    if !data.get_arch().private_registers || !entry_word_is_local(data, space) {
        return None;
    }
    let below = space.wrap_offset(offset.wrapping_neg());
    if below > space.get_highest() >> 1 || below < elem {
        return None;
    }
    let most = below / elem - 1;
    let steps = match walked.contains(&offset) {
        true => (1..=most).take_while(|i| walked.contains(&(offset + i * elem))).count() as u64,
        false => 0,
    };
    let unit = space.get_word_size() as u64;
    let (back, bytes) = accessed_extent(data, base, unit);
    let last = steps.max(most.min(bytes.saturating_sub(1) / elem));
    let back = if unit.is_multiple_of(elem) && back <= (space.get_highest() >> 1) - below { back } else { 0 };
    (last != 0 || back != 0).then_some((offset - back, (last + back / elem) as int4))
}

#[cfg(test)]
#[path = "kuna_framejoin/tests.rs"]
mod tests;
