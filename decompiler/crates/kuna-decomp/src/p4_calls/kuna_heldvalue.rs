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

use std::collections::{HashMap, HashSet};

use kuna_base::space::VarnodeStorage;

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_spillargtrial::{frame_slot, stack_pointer_storage};

/// The most values one question follows.
pub(crate) const MAX_VALUES: usize = 4096;

/// The most blocks a search for a restore visits, and the most a search for a
/// save walks back.
const MAX_BLOCKS: usize = 512;
const MAX_BACK: usize = 8;

/// A Varnode and the constant distance of a value from it.
pub(crate) type Place = (VarnodeId, u64);

/// The values a function holds.
pub(crate) struct Held {
    sp: Option<VarnodeStorage>,
    /// What the function stores in each frame slot.
    slots: HashMap<Place, Vec<VarnodeId>>,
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

/// Where `vn` comes from without following a merge or a frame slot.
pub(crate) fn head(data: &Funcdata, vn: VarnodeId) -> Place {
    let (mut at, mut distance) = (vn, 0u64);
    for _ in 0..256 {
        let Some((next, k)) = step(data, at) else { break };
        at = next;
        distance = distance.wrapping_add(k) & mask(data, vn);
    }
    (at, distance)
}

/// Is `vn` made of nothing but constants and what is loaded from constant
/// addresses: a string's address, a request code, a literal-pool word?
pub(crate) fn is_fixed(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = HashSet::from([vn]);
    let mut open = vec![vn];
    while let Some(at) = open.pop() {
        let Some(v) = data.vbank().get(at) else { return false };
        if v.is_constant() {
            continue;
        }
        let Some(o) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        let first = match o.code() {
            OpCode::CPUI_LOAD => 1,
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => return false,
            OpCode::CPUI_INDIRECT if o.is_indirect_creation() => return false,
            _ => 0,
        };
        let last = if o.code() == OpCode::CPUI_INDIRECT { 1 } else { o.num_input() };
        for input in (first..last).filter_map(|k| o.get_in(k)) {
            if seen.insert(input) {
                open.push(input);
            }
        }
        if seen.len() > MAX_VALUES {
            return false;
        }
    }
    true
}

impl Held {
    /// The values of `data`, without what its frame slots hold.
    fn bare(data: &Funcdata) -> Held {
        Held { sp: stack_pointer_storage(data), slots: HashMap::new() }
    }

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
        let mut seen = HashMap::from([(vn, 0u64)]);
        let mut open: Vec<Place> = vec![(vn, 0)];
        while let Some((at, distance)) = open.pop() {
            let next = match step(data, at) {
                Some(place) => vec![place],
                None => self.behind(data, at, slots),
            };
            if next.is_empty() && found.replace((at, distance)).is_some_and(|f| f != (at, distance)) {
                return None;
            }
            for (from, k) in next {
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
    fn behind(&self, data: &Funcdata, vn: VarnodeId, slots: bool) -> Vec<Place> {
        let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()) else { return Vec::new() };
        let Some(o) = data.obank().get(def) else { return Vec::new() };
        match o.code() {
            OpCode::CPUI_MULTIEQUAL => (0..o.num_input()).filter_map(|k| Some((o.get_in(k)?, 0))).collect(),
            OpCode::CPUI_LOAD if slots => {
                let stored = self.slot(data, def).and_then(|s| self.slots.get(&s)).map_or(&[][..], |v| v);
                let whole = stored.iter().all(|&v| size(data, v) == size(data, vn));
                stored.iter().filter(|_| whole).map(|&v| (v, 0)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Do `a` and `b` hold the same value?
    pub(crate) fn same(&self, data: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
        head(data, a) == head(data, b)
            || self.source(data, a, true).is_some_and(|s| Some(s) == self.source(data, b, true))
    }
}

/// How a caller gets back a value it stored in its frame before a call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Save {
    /// It loads the slot into some other place, as code that keeps its variables
    /// in memory does.
    Reloaded,
    /// It loads the slot into the register the value was in.
    Restored,
}

/// Does the caller keep `vn` in its frame around `call`: store it after the last
/// call before this one, and load it back on a way on from here before the slot
/// is written again?
pub(crate) fn saved_around(data: &Funcdata, call: OpId, vn: VarnodeId) -> Option<Save> {
    let held = Held::bare(data);
    let wanted = head(data, vn);
    let mut found = None;
    let (mut at, mut block) = data.obank().get(call).map(|o| (o.basic_neighbours().0, o.get_parent()))?;
    for _ in 0..=MAX_BACK {
        while let Some(op) = at {
            let o = data.obank().get(op)?;
            if o.is_call() {
                return found;
            }
            if o.code() == OpCode::CPUI_STORE && o.get_in(2).is_some_and(|v| head(data, v) == wanted) {
                match held.slot(data, op).and_then(|slot| loaded_back(data, &held, call, slot, vn)) {
                    Some(Save::Restored) => return Some(Save::Restored),
                    other => found = found.or(other),
                }
            }
            at = o.basic_neighbours().0;
        }
        let b = data.bblocks_ref().block(block?);
        if b.size_in() != 1 {
            break;
        }
        block = Some(b.get_in(0));
        at = data.bb_op_tail(b.get_in(0));
    }
    found
}

/// How `slot` is loaded, as wide as `vn`, on a way on from `call` before it is
/// written again.
fn loaded_back(data: &Funcdata, held: &Held, call: OpId, slot: Place, vn: VarnodeId) -> Option<Save> {
    let register = data.vbank().get(vn)?;
    let (first, block) = data.obank().get(call).map(|o| (o.basic_neighbours().1, o.get_parent()))?;
    let block = block?;
    let mut found = None;
    let mut seen: HashSet<BlockId> = HashSet::new();
    let mut open = vec![(first, block)];
    'paths: while let Some((mut at, block)) = open.pop() {
        while let Some(op) = at {
            let o = data.obank().get(op)?;
            if matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE) && held.slot(data, op) == Some(slot) {
                let out = o.get_out().and_then(|v| data.vbank().get(v));
                if let Some(out) = out.filter(|v| v.get_size() == register.get_size()) {
                    if out.get_addr() == register.get_addr() {
                        return Some(Save::Restored);
                    }
                    found = Some(Save::Reloaded);
                }
                continue 'paths;
            }
            at = o.basic_neighbours().1;
        }
        if seen.len() > MAX_BLOCKS {
            return found;
        }
        let b = data.bblocks_ref().block(block);
        for next in (0..b.size_out()).map(|k| b.get_out(k)) {
            if seen.insert(next) {
                open.push((data.bb_op_head(next), next));
            }
        }
    }
    found
}
