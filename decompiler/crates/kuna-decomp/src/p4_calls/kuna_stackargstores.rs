//! (kuna `calleereadarg`) The stack-argument slots a caller stores into for one call.
//!
//! A slot of the outgoing area keeps the value an earlier call was handed. After
//! `ten(1, .., a, b, c, d)` the call `v4(o, 1, a, b)` of a variadic function has `c` and
//! `d` still lying where its fifth and sixth arguments would be, and the callee's list,
//! recovered from the `va_arg`s it can reach, states both. Heritage gives the call a trial
//! for each. What tells an argument is the store: the caller makes it after the call
//! before, since that call owned the slot.
//!
//! Read from the raw p-code before heritage, whose copy propagation loses the store: the
//! stack pointer and what is computed from it are followed down each block, and a call
//! takes the slots stored on every path since the last one. A path into a loop's head
//! comes from a block not read yet and passes nothing on.
//!
//! 32-bit x86 is left out ([`StackArgStores::covers`] answers yes): its compilers push an
//! argument, call a function for the next one and push that, and its variadic functions
//! take every argument on the stack, where the body's own list ends at the named ones.

use kuna_base::address::sign_extend_sized;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId};
use crate::funcdata::Funcdata;
use crate::varnode::Varnode;

/// The stores of `data` that are still an argument's at each call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackArgStores {
    /// The function was not read, and nothing is known of any call.
    unread: bool,
    calls: Vec<(OpId, Vec<Slot>)>,
}

/// How far above the stack pointer an argument is looked for. A frame's spills lie past
/// its outgoing arguments, and a long function has thousands.
const MAX_AREA: i64 = 0x400;

/// A stored slot, `(offset from the stack pointer as the call finds it, width)`.
type Slot = (i64, int4);

/// Storage, `(space, offset, size)`.
type Place = (int4, u64, int4);

/// What a storage holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    /// The stack pointer plus this.
    Stack(i64),
    Constant(i64),
}

impl Value {
    fn plus(self, other: Value) -> Option<Value> {
        match (self, other) {
            (Value::Constant(a), Value::Constant(b)) => Some(Value::Constant(a.wrapping_add(b))),
            (Value::Stack(a), Value::Constant(b)) | (Value::Constant(a), Value::Stack(b)) => {
                Some(Value::Stack(a.wrapping_add(b)))
            }
            (Value::Stack(_), Value::Stack(_)) => None,
        }
    }

    fn minus(self, other: Value) -> Option<Value> {
        match other {
            Value::Constant(b) => self.plus(Value::Constant(b.wrapping_neg())),
            Value::Stack(_) => None,
        }
    }
}

impl StackArgStores {
    /// Does the caller store into `[offset, offset + size)` of the callee's stack
    /// parameters for the call `op`?
    pub fn covers(&self, op: OpId, offset: i64, size: int4) -> bool {
        let overlaps = |&(at, width): &Slot| at < offset + i64::from(size) && offset < at + i64::from(width);
        self.unread || self.calls.iter().any(|(call, slots)| *call == op && slots.iter().any(overlaps))
    }

    /// Forget every call.
    pub fn clear(&mut self) {
        *self = StackArgStores::default();
    }
}

/// What a path knows, every offset taken from the stack pointer where it stands.
#[derive(Clone, Debug, Default)]
struct Path {
    holds: Vec<(Place, Value)>,
    slots: Vec<Slot>,
}

impl Path {
    /// The stack pointer moved by `step`.
    fn move_by(&mut self, step: i64) {
        for (_, value) in &mut self.holds {
            if let Value::Stack(offset) = value {
                *offset = offset.wrapping_sub(step);
            }
        }
        self.slots.iter_mut().for_each(|s| s.0 -= step);
        self.slots.retain(|s| s.0 >= 0);
    }

    /// What this path and `other` both know.
    fn meet(&mut self, other: &Path) {
        self.holds.retain(|h| other.holds.contains(h));
        self.slots.retain(|s| other.slots.contains(s));
    }
}

/// Read `data`'s raw p-code. Run at the end of `ActionFuncLink`, before heritage.
pub fn read(data: &Funcdata) -> StackArgStores {
    let mut found = StackArgStores::default();
    if data.num_calls() == 0 {
        return found;
    }
    if data.get_arch().x86_32_slots {
        found.unread = true;
        return found;
    }
    let Some(sp) = crate::p4_calls::kuna_spillargtrial::stack_pointer_storage(data) else { return found };
    let Some(space) = sp.space.as_ref().map(|s| s.get_index()) else { return found };
    let sp = (space, sp.offset, sp.size as int4);
    let unique = data.get_arch().manage().get_unique_space().map(|s| s.get_index());
    let mut after: Vec<Option<Path>> = vec![None; data.bblocks_get_size().max(0) as usize];
    for i in order(data) {
        let block = data.bblocks_ref().block(data.bblocks_get_block(i));
        let mut path: Option<Path> = None;
        for k in 0..block.size_in() {
            let from = after.get(data.bblocks_ref().block(block.get_in(k)).get_index() as usize).cloned().flatten().unwrap_or_default();
            match &mut path {
                Some(p) => p.meet(&from),
                None => path = Some(from),
            }
        }
        let mut path = path.unwrap_or_default();
        let mut cur = data.bb_op_head(data.bblocks_get_block(i));
        let mut at = None;
        while let Some(op) = cur {
            // A temporary lives as long as its instruction.
            let addr = data.obank().get(op).map(|o| o.get_addr());
            if addr != at {
                path.holds.retain(|((space, _, _), _)| Some(*space) != unique);
                at = addr;
            }
            step(data, op, &sp, &mut path, &mut found);
            cur = data.obank().get(op).and_then(|o| o.basic_neighbours().1);
        }
        after[i as usize] = Some(path);
    }
    found
}

/// The blocks reachable from the entry, each after every block it is reached from but
/// along a loop's back edge.
fn order(data: &Funcdata) -> Vec<int4> {
    let n = data.bblocks_get_size().max(0) as usize;
    let index = |b: BlockId| data.bblocks_ref().block(b).get_index() as usize;
    let mut seen = vec![false; n];
    let mut post = Vec::with_capacity(n);
    for root in 0..n {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        let mut stack = vec![(root, 0)];
        while let Some(top) = stack.last_mut() {
            let block = data.bblocks_ref().block(data.bblocks_get_block(top.0 as int4));
            if top.1 == block.size_out() {
                post.push(top.0 as int4);
                stack.pop();
                continue;
            }
            top.1 += 1;
            let next = index(block.get_out(top.1 - 1));
            if next < n && !std::mem::replace(&mut seen[next], true) {
                stack.push((next, 0));
            }
        }
    }
    post.reverse();
    post
}

/// Follow one op.
fn step(data: &Funcdata, op: OpId, sp: &Place, path: &mut Path, found: &mut StackArgStores) {
    let Some(o) = data.obank().get(op) else { return };
    let input = |i: int4| o.get_in(i).and_then(|v| data.vbank().get(v));
    let storage = |v: &Varnode| (v.get_space().get_index(), v.get_offset(), v.get_size());
    let value = |v: &Varnode| {
        if v.is_constant() {
            return Some(Value::Constant(sign_extend_sized(v.get_offset(), v.get_size(), 8) as i64));
        }
        let place = storage(v);
        if place == *sp { Some(Value::Stack(0)) } else { path.holds.iter().find(|h| h.0 == place).map(|h| h.1) }
    };
    match o.code() {
        OpCode::CPUI_STORE => {
            let (Some(Value::Stack(to)), Some(stored)) = (input(1).and_then(value), input(2)) else { return };
            let slot = (to, stored.get_size());
            if (0..MAX_AREA).contains(&to) && !path.slots.contains(&slot) {
                path.slots.push(slot);
            }
            return;
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            let slots = std::mem::take(&mut path.slots);
            path.holds.clear();
            if !slots.is_empty() {
                found.calls.push((op, slots));
            }
            return;
        }
        _ => {}
    }
    let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)).map(storage) else { return };
    let left = input(0).and_then(value);
    let right = input(1).and_then(value);
    let result = match o.code() {
        OpCode::CPUI_COPY => left,
        OpCode::CPUI_INT_ADD => left.zip(right).and_then(|(a, b)| a.plus(b)),
        OpCode::CPUI_INT_SUB => left.zip(right).and_then(|(a, b)| a.minus(b)),
        _ => None,
    };
    if out == *sp {
        match result {
            Some(Value::Stack(offset)) => path.move_by(offset),
            _ => *path = Path::default(),
        }
        return;
    }
    path.holds.retain(|((space, offset, size), _)| {
        *space != out.0 || *offset >= out.1.wrapping_add(out.2 as u64) || out.1 >= offset.wrapping_add(*size as u64)
    });
    if let Some(value) = result {
        path.holds.push((out, value));
    }
}
