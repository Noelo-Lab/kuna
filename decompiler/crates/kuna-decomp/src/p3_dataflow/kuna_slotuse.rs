//! (kuna `slotbarrier`) What the function does with the value of a stack slot.
//!
//! Most slots whose address was handed out are written by the callee and by
//! nobody else: a `QString` a call fills in, whose data pointer the caller then
//! follows to count a reference down. A guard at the locked instruction would
//! only reread the pointer. [`SlotUse`] tells such a slot from one another
//! agent signals through, by walking back from each comparison and from each
//! address memory is accessed at to the slots the value came from.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use super::kuna_slotescape::Slots;
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashSet;

/// The stack Varnodes of the function by the use their value is put to.
#[derive(Debug, Default)]
pub struct SlotUse {
    /// The value decides a comparison.
    tested: FxHashSet<VarnodeId>,
    tested_ranges: Vec<(Address, int4)>,
    /// The value is, or is part of, an address memory is accessed at.
    address_ranges: Vec<(Address, int4)>,
    /// The function stores a constant there: a test of it folds.
    constant_ranges: Vec<(Address, int4)>,
}

impl SlotUse {
    pub fn new(fd: &Funcdata, stack: &Rc<AddrSpace>) -> SlotUse {
        let (mut compared, mut addresses, mut constants) = (Vec::new(), Vec::new(), FxHashSet::default());
        for op in fd.obank().iter_alive().filter_map(|id| fd.obank().get(id)) {
            match op.code() {
                OpCode::CPUI_CBRANCH => compared.extend(op.get_in(1)),
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL => compared.extend(op.get_in(0).into_iter().chain(op.get_in(1))),
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE => addresses.extend(op.get_in(1)),
                OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND => addresses.extend(op.get_in(0)),
                OpCode::CPUI_COPY if op.get_in(0).is_some_and(|vn| is_constant(fd, vn)) => constants.extend(
                    op.get_out().filter(|&vn| fd.vbank().get(vn).is_some_and(|v| Rc::ptr_eq(v.get_space(), stack))),
                ),
                _ => {}
            }
        }
        let slots = Slots::new(fd, stack);
        let tested = trace(fd, stack, &slots, compared, false);
        let ranges = |found: &FxHashSet<VarnodeId>| {
            let mut all: Vec<(Address, int4)> = found
                .iter()
                .filter_map(|&id| fd.vbank().get(id))
                .map(|v| (v.get_addr().clone(), v.get_size()))
                .collect();
            all.sort();
            all.dedup();
            all
        };
        let address_ranges = ranges(&trace(fd, stack, &slots, addresses, true));
        SlotUse { tested_ranges: ranges(&tested), constant_ranges: ranges(&constants), tested, address_ranges }
    }

    /// Does the value of the stack Varnode `vn` decide a comparison?
    pub fn is_tested(&self, vn: VarnodeId) -> bool {
        self.tested.contains(&vn)
    }

    /// Does a value read from `[addr, addr+size)` decide a comparison?
    pub fn tests(&self, addr: &Address, size: int4) -> bool {
        overlaps(&self.tested_ranges, addr, size)
    }

    /// Does the function store a constant to a part of `[addr, addr+size)`?
    pub fn sets(&self, addr: &Address, size: int4) -> bool {
        overlaps(&self.constant_ranges, addr, size)
    }

    /// Is memory accessed through a value read from `[addr, addr+size)`?
    pub fn follows(&self, addr: &Address, size: int4) -> bool {
        overlaps(&self.address_ranges, addr, size)
    }
}

/// Is `vn` a constant, or a copy of one?
fn is_constant(fd: &Funcdata, vn: VarnodeId) -> bool {
    fd.vbank().get(vn).is_some_and(|v| {
        v.is_constant()
            || v.get_def().and_then(|id| fd.obank().get(id)).is_some_and(|op| {
                op.code() == OpCode::CPUI_COPY && op.get_in(0).and_then(|vn| fd.vbank().get(vn)).is_some_and(|v| v.is_constant())
            })
    })
}

pub(super) fn overlaps(ranges: &[(Address, int4)], addr: &Address, size: int4) -> bool {
    ranges.iter().any(|(at, width)| at.overlap(0, addr, size) >= 0 || addr.overlap(0, at, *width) >= 0)
}

/// The stack Varnodes the values `roots` are computed from without a memory
/// access or a call in between. A slot copied to another slot is followed too. An
/// `address` is followed through pointer arithmetic only: an index is no pointer.
fn trace(fd: &Funcdata, stack: &Rc<AddrSpace>, slots: &Slots, roots: Vec<VarnodeId>, address: bool) -> FxHashSet<VarnodeId> {
    let mut found: FxHashSet<VarnodeId> = FxHashSet::default();
    let mut seen: FxHashSet<VarnodeId> = roots.iter().copied().collect();
    let mut work = roots;
    while let Some(vn) = work.pop() {
        let Some(v) = fd.vbank().get(vn) else { continue };
        if Rc::ptr_eq(v.get_space(), stack) {
            found.insert(vn);
            if v.get_def().is_none() {
                let writes = slots.overlapping(fd, v.get_offset(), v.get_size());
                work.extend(writes.filter(|&id| fd.vbank().get(id).is_some_and(|v| v.get_def().is_some())).filter(|&id| seen.insert(id)));
                continue;
            }
        }
        let Some(op) = v.get_def().and_then(|id| fd.obank().get(id)) else { continue };
        let inputs = match op.code() {
            OpCode::CPUI_LOAD | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_NEW => 0,
            OpCode::CPUI_INDIRECT => 1,
            OpCode::CPUI_COPY
            | OpCode::CPUI_CAST
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_PTRADD
            | OpCode::CPUI_PTRSUB
            | OpCode::CPUI_SEGMENTOP => op.num_input(),
            _ if address => 0,
            _ => op.num_input(),
        };
        work.extend((0..inputs).filter_map(|i| op.get_in(i)).filter(|&id| seen.insert(id)));
    }
    found
}
