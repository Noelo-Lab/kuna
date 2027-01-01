//! (kuna) What value a register holds, read off p-code that heritage has not
//! folded yet: how two calls are seen to pass the same value, and a call to be
//! wrapped in a save and restore of one.
//!
//! `ActionActiveParam` runs before `ActionStackPtrFlow`, so a value the caller
//! keeps in its frame is still a `STORE` and a `LOAD` through the stack pointer,
//! and each `lea rsi,[rsp+0x90]` is an addition to its own version of that
//! register. A value is described here by the Varnode it comes from and a
//! constant distance from it, following copies, the guards calls leave,
//! constant additions, merges, and frame slots.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use kuna_base::space::VarnodeStorage;

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_spillargtrial::{frame_slot, stack_pointer_storage};

/// The most values one question follows.
pub(crate) const MAX_VALUES: usize = 4096;

/// The most ops a search for a reload visits, and the most blocks a search for a
/// save walks back.
const MAX_OPS: usize = 8192;
const MAX_BACK: usize = 8;

/// A Varnode and the constant distance of a value from it.
pub(crate) type Place = (VarnodeId, u64);

/// The values a function holds.
pub(crate) struct Held {
    sp: Option<VarnodeStorage>,
    /// What the function stores in each frame slot.
    slots: HashMap<Place, Vec<VarnodeId>>,
    /// The heads already worked out.
    heads: RefCell<HashMap<VarnodeId, Place>>,
}

/// The Varnode `vn` is a constant distance from, one op back.
fn step(data: &Funcdata, vn: VarnodeId) -> Option<Place> {
    let o = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    let constant = |k| {
        let v = data.vbank().get(o.get_in(k)?)?;
        v.is_constant().then(|| v.get_offset())
    };
    match o.code() {
        OpCode::CPUI_COPY => Some((o.get_in(0)?, 0)),
        OpCode::CPUI_INDIRECT if !o.is_indirect_creation() => Some((o.get_in(0)?, 0)),
        OpCode::CPUI_INT_ADD => match (constant(0), constant(1)) {
            (None, Some(k)) => Some((o.get_in(0)?, k)),
            (Some(k), None) => Some((o.get_in(1)?, k)),
            _ => None,
        },
        OpCode::CPUI_INT_SUB => Some((o.get_in(0)?, constant(1)?.wrapping_neg())),
        _ => None,
    }
}

fn size(data: &Funcdata, vn: VarnodeId) -> i32 {
    data.vbank().get(vn).map_or(0, |v| v.get_size())
}

fn mask(data: &Funcdata, vn: VarnodeId) -> u64 {
    match size(data, vn) {
        s @ 1..=7 => (1u64 << (s * 8)) - 1,
        _ => u64::MAX,
    }
}

impl Held {
    /// The values of `data`, without what its frame slots hold.
    fn bare(data: &Funcdata) -> Held {
        Held { sp: stack_pointer_storage(data), slots: HashMap::new(), heads: RefCell::default() }
    }

    /// The values of `data`. Built once for all the calls of a function: it reads
    /// every op.
    pub(crate) fn new(data: &Funcdata) -> Held {
        let mut held = Held::bare(data);
        let mut stores = Vec::new();
        for b in 0..data.bblocks_get_size() {
            let mut at = data.bb_op_head(data.bblocks_get_block(b));
            while let Some(o) = at.and_then(|op| data.obank().get(op)) {
                if o.code() == OpCode::CPUI_STORE {
                    if let (Some(slot), Some(value)) = (at.and_then(|op| held.slot(data, op)), o.get_in(2)) {
                        stores.push((slot, value));
                    }
                }
                at = o.basic_neighbours().1;
            }
        }
        for (slot, value) in stores {
            held.slots.entry(slot).or_default().push(value);
        }
        held
    }

    /// Where `vn` comes from without following a merge or a frame slot.
    pub(crate) fn head(&self, data: &Funcdata, vn: VarnodeId) -> Place {
        let mut heads = self.heads.borrow_mut();
        let mut passed = Vec::new();
        let (mut at, mut distance) = (vn, 0u64);
        loop {
            if let Some(&(head, k)) = heads.get(&at) {
                (at, distance) = (head, distance.wrapping_add(k));
                break;
            }
            let Some((next, k)) = step(data, at) else { break };
            passed.push((at, distance));
            (at, distance) = (next, distance.wrapping_add(k));
        }
        for (from, k) in passed {
            heads.insert(from, (at, distance.wrapping_sub(k)));
        }
        (at, distance & mask(data, vn))
    }

    /// The frame slot the `LOAD` or `STORE` at `op` accesses.
    fn slot(&self, data: &Funcdata, op: OpId) -> Option<Place> {
        let pointer = data.obank().get(op)?.get_in(1)?;
        frame_slot(data, pointer, self.sp.as_ref()?)?;
        self.source(data, pointer, false)
    }

    /// The one place `vn` comes from, or `None` when there are two. With `slots`
    /// a value loaded from the frame comes from what the function stores there.
    fn source(&self, data: &Funcdata, vn: VarnodeId, slots: bool) -> Option<Place> {
        let mut found: Option<Place> = None;
        let first = self.head(data, vn);
        let mut seen = HashMap::from([first]);
        let mut open = vec![first];
        while let Some((at, distance)) = open.pop() {
            let behind = self.behind(data, at, slots);
            if behind.is_empty() && found.replace((at, distance)).is_some_and(|f| f != (at, distance)) {
                return None;
            }
            for from in behind {
                let (from, k) = self.head(data, from);
                let there = distance.wrapping_add(k) & mask(data, vn);
                match seen.insert(from, there) {
                    Some(before) if before != there => return None,
                    Some(_) => {}
                    None => open.push((from, there)),
                }
            }
            if seen.len() > MAX_VALUES {
                return None;
            }
        }
        found
    }

    /// The values that meet in `vn`: a merge's inputs, or what the function
    /// stores in the frame slot it is loaded from.
    fn behind(&self, data: &Funcdata, vn: VarnodeId, slots: bool) -> Vec<VarnodeId> {
        let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()) else { return Vec::new() };
        let Some(o) = data.obank().get(def) else { return Vec::new() };
        match o.code() {
            OpCode::CPUI_MULTIEQUAL => (0..o.num_input()).filter_map(|k| o.get_in(k)).collect(),
            OpCode::CPUI_LOAD if slots => {
                let Some(stored) = self.slot(data, def).and_then(|s| self.slots.get(&s)) else { return Vec::new() };
                let whole = stored.iter().all(|&v| size(data, v) == size(data, vn));
                if whole { stored.clone() } else { Vec::new() }
            }
            _ => Vec::new(),
        }
    }

    /// What tells `vn`'s value from another: two Varnodes that share either place
    /// hold the same one.
    pub(crate) fn places(&self, data: &Funcdata, vn: VarnodeId) -> (Place, Option<Place>) {
        (self.head(data, vn), self.source(data, vn, true))
    }
}

/// Does the caller keep `vn` in its frame around `call`: store it after the last
/// call before this one, and load it back on a way on from here before the slot
/// is written again?
pub(crate) fn saved_around(data: &Funcdata, call: OpId, vn: VarnodeId) -> bool {
    let held = Held::bare(data);
    let wanted = held.head(data, vn);
    let Some((mut at, Some(mut block))) = data.obank().get(call).map(|o| (o.basic_neighbours().0, o.get_parent())) else {
        return false;
    };
    for _ in 0..=MAX_BACK {
        while let Some(op) = at {
            let Some(o) = data.obank().get(op) else { return false };
            if o.is_call() {
                return false;
            }
            if o.code() == OpCode::CPUI_STORE
                && o.get_in(2).is_some_and(|v| held.head(data, v) == wanted)
                && held.slot(data, op).is_some_and(|slot| loaded_back(data, &held, call, slot, size(data, vn)))
            {
                return true;
            }
            at = o.basic_neighbours().0;
        }
        let b = data.bblocks_ref().block(block);
        if b.size_in() != 1 {
            return false;
        }
        block = b.get_in(0);
        at = data.bb_op_tail(block);
    }
    false
}

/// Is `slot` loaded, `width` bytes wide, on a way on from `call` before it is
/// written again?
fn loaded_back(data: &Funcdata, held: &Held, call: OpId, slot: Place, width: i32) -> bool {
    let Some((first, Some(block))) = data.obank().get(call).map(|o| (o.basic_neighbours().1, o.get_parent())) else {
        return false;
    };
    let mut seen: HashSet<BlockId> = HashSet::new();
    let mut open = vec![(first, block)];
    let mut ops = 0;
    'paths: while let Some((mut at, block)) = open.pop() {
        while let Some(op) = at {
            let Some(o) = data.obank().get(op) else { return false };
            if matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE) && held.slot(data, op) == Some(slot) {
                if o.code() == OpCode::CPUI_LOAD && o.get_out().is_some_and(|v| size(data, v) == width) {
                    return true;
                }
                continue 'paths;
            }
            at = o.basic_neighbours().1;
            ops += 1;
            if ops > MAX_OPS {
                return false;
            }
        }
        let b = data.bblocks_ref().block(block);
        for next in (0..b.size_out()).map(|k| b.get_out(k)) {
            if seen.insert(next) {
                open.push((data.bb_op_head(next), next));
            }
        }
    }
    false
}
