//! (kuna `carmelc tasking`) Keep the state of hardware loops inside the function.
//!
//! A block repeat saves the start, end and count of the loop around it in the
//! registers of that level, and `pstatus` has the level. A function that is entered at an
//! unknown level therefore handles four cases at every loop, and leaves all registers behind.
//! But it does the same at each level: it opens and closes its own, and what
//! was open before is open again. In TASKING C this is the rule at every call and return, so the
//! function can count its levels from zero, and its loop registers are variables.
//!
//! This does not hold where code names the state, as a context switch does, or calls such
//! code ([`names`]). Nor does it with more than four levels, where the chip loses the outer
//! loop. The survey refuses both ([`super::kuna_carmelqueues`]).

use super::super::kuna_carmelmask::Builder;
use super::super::location;
use super::*;
use crate::context::VarnodeId;
use std::collections::BTreeSet;

const REGISTERS: [&str; 15] = [
    "lc", "lsa", "lea", "lc1", "lc2", "lc3", "lc4", "lsa1", "lsa2", "lsa3", "lsa4", "lea1", "lea2", "lea3", "lea4",
];
/// Words from before a pop, and what the lift keeps of the last pops and openers.
const PRIVATE: [&str; 26] = [
    "heldLsa1", "heldLsa2", "heldLsa3", "heldLea1", "heldLea2", "heldLea3", "heldLc1", "heldLc2", "heldLc3",
    "heldStatus1", "heldStatus2", "heldStatus3", "levelLsa1", "levelLsa2", "levelLsa3", "levelLea1", "levelLea2",
    "levelLea3", "levelLc1", "levelLc2", "levelLc3", "priorCount", "previousStart", "onePass", "startAge", "countAge",
];
/// How many of them only a pop writes.
const POPPED: usize = 21;
const AGES: [&str; 4] = ["lsaAge", "leaAge", "lcAge", "statusAge"];

pub(super) struct Places { status: Loc, mask: Loc, registers: Vec<Loc>, private: Vec<Loc>, stops: Stops }

impl Places {
    pub(super) fn new(arch: &Architecture) -> Option<Self> {
        let place = |name: &&str| {
            let r = arch.translate().get_register_data(name).ok()?;
            Some(Loc(r.space?.get_index(), r.offset, r.size as i32))
        };
        Some(Self {
            status: place(&"pstatus")?,
            mask: place(&"interruptMask")?,
            registers: REGISTERS.iter().map(place).collect::<Option<_>>()?,
            private: PRIVATE.iter().chain(&AGES).map(place).collect::<Option<_>>()?,
            stops: Stops::new(arch),
        })
    }

    fn state(&self, at: Loc) -> bool {
        at.overlaps(self.status) || self.registers.iter().chain(&self.private).any(|loc| loc.overlaps(at))
    }

    /// Does `body` read or write the loop state other than to run its own loops? Then a value
    /// from it reaches memory, another register or an unknown operation, or a pop replaces it.
    pub(super) fn names(&self, body: &Funcdata) -> bool {
        let mut tainted: BTreeSet<(u64, i32)> = BTreeSet::new();
        let mut at = None;
        for i in 0..body.bblocks_get_size() {
            for id in body.bb_ops(body.bblocks_get_block(i)) {
                let op = body.obank().get(id).unwrap();
                // Temporaries end with their instruction.
                if at.as_ref() != Some(op.get_addr()) {
                    tainted.clear();
                    at = Some(op.get_addr().clone());
                }
                let out = op.get_out().and_then(|v| location(body, v));
                if out.is_some_and(|out| self.private[..POPPED].iter().any(|loc| loc.overlaps(out))) { return true; }
                let temporary = |v: VarnodeId| {
                    let v = body.vbank().get(v)?;
                    (v.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL).then_some((v.get_offset(), v.get_size()))
                };
                let from = (0..op.num_input()).filter_map(|slot| op.get_in(slot)).any(|v| {
                    location(body, v).is_some_and(|loc| self.state(loc))
                        || temporary(v).is_some_and(|(at, size)| tainted.iter().any(|&(o, n)| at < o + n as u64 && o < at + size as u64))
                });
                if !from { continue; }
                match (op.code(), out) {
                    (OpCode::CPUI_CBRANCH, _) => {}
                    // The end of a block whose starts are all known.
                    (OpCode::CPUI_BRANCHIND, _) if body.find_jump_table(id).is_some() => {}
                    (OpCode::CPUI_CALLOTHER, None) => {
                        let index = op.get_in(0).and_then(|v| body.vbank().get(v)).map(|v| v.get_offset());
                        if !self.stops.contains(index) { return true; }
                    }
                    (_, Some(out)) if self.state(out) => {}
                    (_, Some(_)) => match op.get_out().and_then(temporary) {
                        Some(out) => { tainted.insert(out); }
                        None => return true,
                    },
                    _ => return true,
                }
            }
        }
        false
    }

    /// Give `data` loop registers of its own, and levels that count from zero. False if it has none.
    ///
    /// `pstatus` also has the interrupt mask. A function that leaves the mask alone uses the word for
    /// its loops only, so its `pstatus` is a variable, too, and the real one stays as it was.
    pub(super) fn own(&self, data: &mut Funcdata) -> KunaResult<bool> {
        let mut uses = Vec::new();
        let mut status = false;
        let masks = data.obank().iter_alive().any(|id| {
            data.obank().get(id).and_then(|op| op.get_out()).and_then(|v| location(data, v)).is_some_and(|out| out.overlaps(self.mask))
        });
        let mut own_registers = self.registers.clone();
        if !masks { own_registers.push(self.status); }
        for id in data.obank().iter_alive() {
            let op = data.obank().get(id).unwrap();
            let slots = std::iter::once((-1, op.get_out())).chain((0..op.num_input()).map(|slot| (slot, op.get_in(slot))));
            for (slot, vn) in slots {
                let Some(at) = vn.and_then(|v| location(data, v)) else { continue };
                status |= at.overlaps(self.status);
                let Some(register) = own_registers.iter().position(|loc| loc.overlaps(at)) else { continue };
                let whole = own_registers[register];
                // The end of a block that still jumps through its register.
                let jumps = matches!(op.code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND);
                if jumps || at.1 < whole.1 || at.1 + at.2 as u64 > whole.1 + whole.2 as u64 { return Ok(false); }
                uses.push((id, slot, register, at.1 - whole.1, at.2));
            }
        }
        if uses.is_empty() || !status { return Ok(false); }
        let entry = data.bblocks_get_block(0);
        let addr = data.get_address().clone();
        let mut build = Builder { data, addr };
        let mut own: BTreeMap<usize, Address> = BTreeMap::new();
        for &(id, slot, register, offset, size) in &uses {
            if let std::collections::btree_map::Entry::Vacant(place) = own.entry(register) {
                let zero = build.data.new_constant(own_registers[register].2, 0);
                let op = build.op(OpCode::CPUI_COPY, &[zero])?;
                let out = build.data.new_unique_out(own_registers[register].2, op)?;
                place.insert(build.data.vbank().get(out).unwrap().get_addr().clone());
                build.data.op_insert_begin(op, entry);
            }
            let at = &own[&register] + offset as i64;
            if slot < 0 {
                build.data.op_unset_output(id);
                build.data.new_varnode_out(size, &at, id)?;
            } else {
                let vn = build.data.new_varnode(size, &at, None);
                build.data.op_set_input(id, vn, slot)?;
            }
        }
        if !masks { return Ok(true); }
        // The level of the caller goes back into `pstatus` at each transfer.
        let registers = build.data.get_arch().manage().get_space_by_name("register").cloned()
            .ok_or_else(|| kuna_base::error::KunaError::lowlevel("Carmel has no register space"))?;
        let place = Address::new(registers, self.status.1);
        let first = build.data.bb_op_head(entry).unwrap();
        let outer = level(&mut build, &place, first)?;
        merge(&mut build, &place, None, first)?;
        let transfers: Vec<OpId> = build.data.obank().iter_alive().filter(|&id| {
            matches!(build.data.obank().get(id).unwrap().code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN)
        }).collect();
        for id in transfers {
            build.addr = build.data.obank().get(id).unwrap().get_addr().clone();
            let call = build.data.obank().get(id).unwrap().code() != OpCode::CPUI_RETURN;
            let inner = if call { Some(level(&mut build, &place, id)?) } else { None };
            merge(&mut build, &place, Some(&outer), id)?;
            if let Some(inner) = inner {
                if let Some(next) = build.data.obank().get(id).unwrap().basic_neighbours().1 {
                    merge(&mut build, &place, Some(&inner), next)?;
                }
            }
        }
        Ok(true)
    }
}

/// The activity bit and the level in `pstatus`.
const LEVEL: u64 = 0xf;

/// Keep the level of `status` in a temporary in front of `before`.
fn level(build: &mut Builder, status: &Address, before: OpId) -> KunaResult<Address> {
    let word = build.data.new_varnode(2, status, None);
    let mask = build.data.new_constant(2, LEVEL);
    let op = build.op(OpCode::CPUI_INT_AND, &[word, mask])?;
    let out = build.data.new_unique_out(2, op)?;
    build.insert(op, (before, false));
    Ok(build.data.vbank().get(out).unwrap().get_addr().clone())
}

/// Replace the level in `status` in front of `before`, by zero without one.
fn merge(build: &mut Builder, status: &Address, level: Option<&Address>, before: OpId) -> KunaResult<()> {
    let word = build.data.new_varnode(2, status, None);
    let mask = build.data.new_constant(2, 0xffff & !LEVEL);
    let mut op = build.op(OpCode::CPUI_INT_AND, &[word, mask])?;
    if let Some(level) = level {
        let rest = build.data.new_unique_out(2, op)?;
        build.insert(op, (before, false));
        let level = build.data.new_varnode(2, level, None);
        op = build.op(OpCode::CPUI_INT_OR, &[rest, level])?;
    }
    build.data.new_varnode_out(2, status, op)?;
    build.insert(op, (before, false));
    Ok(())
}
