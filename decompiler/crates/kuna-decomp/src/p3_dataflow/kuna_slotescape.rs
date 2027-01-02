//! (kuna `slotbarrier`) Which stack addresses leave the function.
//!
//! `AliasChecker` takes every address it sees used as a value for a possible
//! alias of all that lies above it. At a call that is the right caution. At a
//! memory barrier it is too much: unoptimized code keeps `&local` in another
//! local and reads it back, and no other thread learns of it. [`published`]
//! follows each gathered pointer through copies, arithmetic, joins and the
//! slots it is kept in, and drops one whose every use stays inside the
//! function: an address to load from or store to, a comparison, or a slot no
//! published pointer reaches.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::varmap::AliasChecker;

/// How many values one pointer is followed through before it counts as published.
const BUDGET: usize = 2048;

/// The byte offsets of the stack addresses another agent can learn.
#[derive(Debug, Default)]
pub struct Published {
    offsets: Vec<uintb>,
    /// Offsets from here up are locals, those below are the caller's area.
    boundary: uintb,
}

impl Published {
    /// Can the byte at `offset` be reached from a published address? As in
    /// `AliasChecker::has_local_alias`, everything above one on the same side of
    /// the return address can.
    pub fn reaches(&self, offset: uintb) -> bool {
        self.offsets.iter().any(|&at| at <= offset && (at >= self.boundary) == (offset >= self.boundary))
    }
}

/// The pointers `checker` gathered into `stack` that leave the function.
pub fn published(fd: &Funcdata, checker: &AliasChecker, stack: &Rc<AddrSpace>) -> Published {
    let mut found = Published { offsets: Vec::new(), boundary: checker.get_local_boundary() };
    let slots = Slots::new(fd, stack);
    let mut kept: Vec<(uintb, Vec<uintb>)> = Vec::new();
    for (base, &at) in checker.get_add_base().iter().zip(checker.get_alias()) {
        match follow(fd, stack, &slots, base.base) {
            Some(slots) => kept.push((at, slots)),
            None => found.offsets.push(at),
        }
    }
    loop {
        let before = kept.len();
        let (inside, out): (Vec<_>, Vec<_>) =
            kept.into_iter().partition(|(_, slots)| !slots.iter().any(|&last| found.reaches(last)));
        found.offsets.extend(out.into_iter().map(|(at, _)| at));
        kept = inside;
        if kept.len() == before {
            return found;
        }
    }
}

/// The stack Varnodes of the function by offset.
pub(super) struct Slots {
    at: BTreeMap<uintb, Vec<VarnodeId>>,
    widest: uintb,
}

impl Slots {
    pub(super) fn new(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Slots {
        let mut slots = Slots { at: BTreeMap::new(), widest: 1 };
        for id in fd.vbank().iter_loc() {
            let Some(v) = fd.vbank().get(id).filter(|v| Rc::ptr_eq(v.get_space(), stack)) else { continue };
            slots.at.entry(v.get_offset()).or_default().push(id);
            slots.widest = slots.widest.max(v.get_size() as uintb);
        }
        slots
    }

    /// The Varnodes that share a byte with `[offset, offset+size)`.
    pub(super) fn overlapping<'a>(&'a self, fd: &'a Funcdata, offset: uintb, size: int4) -> impl Iterator<Item = VarnodeId> + 'a {
        let last = offset.saturating_add(size as uintb - 1);
        self.at
            .range(offset.saturating_sub(self.widest - 1)..=last)
            .flat_map(|(_, ids)| ids.iter().copied())
            .filter(move |&id| fd.vbank().get(id).is_some_and(|v| v.get_offset().saturating_add(v.get_size() as uintb - 1) >= offset))
    }
}

/// The last byte of each slot the pointer `base` is kept in; `None` if it leaves
/// the function.
fn follow(fd: &Funcdata, stack: &Rc<AddrSpace>, slots: &Slots, base: VarnodeId) -> Option<Vec<uintb>> {
    let data = fd.get_arch().manage().get_default_data_space()?;
    let mut kept = Vec::new();
    let mut seen: BTreeSet<VarnodeId> = BTreeSet::from([base]);
    // A pointer still in the tree `AliasChecker` walked has its sums gathered
    // on their own.
    let mut work = vec![(base, true)];
    while let Some((vn, tree)) = work.pop() {
        if seen.len() > BUDGET {
            return None;
        }
        let v = fd.vbank().get(vn)?;
        let on_stack = Rc::ptr_eq(v.get_space(), stack);
        let mut unread = true;
        for id in v.descend_iter() {
            unread = false;
            let op = fd.obank().get(id)?;
            let next_tree = match op.code() {
                OpCode::CPUI_LOAD
                | OpCode::CPUI_RETURN
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL
                | OpCode::CPUI_INT_CARRY
                | OpCode::CPUI_INT_SCARRY
                | OpCode::CPUI_INT_SBORROW => continue,
                OpCode::CPUI_STORE if op.get_in(2) != Some(vn) => continue,
                OpCode::CPUI_STORE | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => return None,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_SEGMENTOP if tree => continue,
                OpCode::CPUI_INT_SUB if tree && op.get_in(1) != Some(vn) => continue,
                // The register is alive into the call and may be an argument.
                OpCode::CPUI_INDIRECT if !on_stack && at_call(fd, id) => return None,
                OpCode::CPUI_COPY => tree,
                _ => false,
            };
            let out = op.get_out()?;
            let o = fd.vbank().get(out)?;
            if Rc::ptr_eq(o.get_space(), stack) {
                // A slot nothing reads may be an argument no call has claimed yet.
                if !slots.overlapping(fd, o.get_offset(), o.get_size()).any(|id| is_read(fd, id)) {
                    return None;
                }
                kept.push(o.get_offset().saturating_add(o.get_size() as uintb - 1));
                work.extend(slots.overlapping(fd, o.get_offset(), o.get_size()).filter(|&id| seen.insert(id)).map(|id| (id, false)));
            } else if Rc::ptr_eq(o.get_space(), data) {
                return None;
            } else if seen.insert(out) {
                work.push((out, next_tree));
            }
        }
        // Nothing reads the register: a system call the function makes may.
        if unread && !on_stack && v.get_space().get_type() == spacetype::IPTR_PROCESSOR {
            return None;
        }
    }
    Some(kept)
}

/// Does an operation other than a call's guard read the Varnode?
fn is_read(fd: &Funcdata, vn: VarnodeId) -> bool {
    fd.vbank().get(vn).is_some_and(|v| {
        v.descend_iter().any(|op| fd.obank().get(op).is_some_and(|op| op.code() != OpCode::CPUI_INDIRECT))
    })
}

fn at_call(fd: &Funcdata, indirect: OpId) -> bool {
    super::kuna_indirectanchor::anchor_of(fd, indirect)
        .and_then(|cause| fd.obank().get(cause))
        .is_none_or(|op| matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER))
}
