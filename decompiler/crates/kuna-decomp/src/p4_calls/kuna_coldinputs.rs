//! (kuna) A register that only a write still in flight at the entry lets through.
//!
//! A Carmel function that overwrites `r5` does so unless a later write of its caller's is
//! still on the way and wins. The body therefore has a path from the `r5` of the entry to
//! its uses, but no caller that follows the convention passes anything on it: with nothing
//! in flight the function never looks at what it was given. Such a value belongs to the
//! state of the entry, like the write itself, and is no argument. It still is a parameter
//! where a later pointer register is one: the order of the registers is fixed
//! ([`super::kuna_pointerslots`]).
//!
//! `pendingP0` and `pendingP1` say which pointer registers have such a write. The question
//! is asked of the finished body with both 0: is the value still used?

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::calc_mask;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, VarnodeId};
use crate::database::DatabaseArch as _;
use crate::funcdata::Funcdata;

/// The paths that a body takes with no pointer write in flight at its entry.
pub(crate) struct Cold<'a> {
    data: &'a Funcdata,
    reached: BTreeSet<BlockId>,
    /// The only way out of a block whose branch is decided.
    taken: BTreeMap<BlockId, int4>,
}

impl<'a> Cold<'a> {
    /// None when `data` is no Carmel function, or decides no branch by what is in flight.
    pub(crate) fn new(data: &'a Funcdata) -> Option<Cold<'a>> {
        if !data.get_arch().private_registers {
            return None;
        }
        let blocks = data.bblocks_ref();
        let mut taken = BTreeMap::new();
        for i in 0..data.bblocks_get_size() {
            let bl = data.bblocks_get_block(i);
            let Some(op) = blocks.struct_last_op(bl).and_then(|op| data.obank().get(op)) else { continue };
            if op.code() != OpCode::CPUI_CBRANCH || blocks.block(bl).size_out() != 2 {
                continue;
            }
            if let Some(value) = op.get_in(1).and_then(|vn| value(data, vn, 16)) {
                taken.insert(bl, int4::from((value != 0) != op.is_boolean_flip()));
            }
        }
        if taken.is_empty() {
            return None;
        }
        let mut cold = Cold { data, reached: BTreeSet::new(), taken };
        let mut work = vec![data.bblocks_get_block(0)];
        while let Some(bl) = work.pop() {
            if cold.reached.insert(bl) {
                let block = blocks.block(bl);
                work.extend((0..block.size_out()).filter(|i| cold.leaves(bl, *i)).map(|i| block.get_out(i)));
            }
        }
        Some(cold)
    }

    fn leaves(&self, bl: BlockId, out: int4) -> bool {
        self.taken.get(&bl).is_none_or(|taken| *taken == out)
    }

    /// Is the input `vn` read, but only where a write in flight at the entry lets it through?
    pub(crate) fn unused(&self, vn: VarnodeId) -> bool {
        let data = self.data;
        let mut seen = BTreeSet::from([vn]);
        let mut work = vec![vn];
        let mut read = false;
        while let Some(vn) = work.pop() {
            let Some(v) = data.vbank().get(vn) else { return false };
            for id in v.descend_iter() {
                read = true;
                let Some(op) = data.obank().get(id) else { return false };
                let Some(bl) = op.get_parent() else { return false };
                if !self.reached.contains(&bl) {
                    continue;
                }
                match op.code() {
                    OpCode::CPUI_COPY | OpCode::CPUI_CAST => {}
                    OpCode::CPUI_MULTIEQUAL => {
                        let block = data.bblocks_ref().block(bl);
                        let arrives = (0..op.num_input()).any(|i| {
                            op.get_in(i) == Some(vn)
                                && self.reached.contains(&block.get_in(i))
                                && self.leaves(block.get_in(i), block.get_in_rev_index(i))
                        });
                        if !arrives {
                            continue;
                        }
                    }
                    _ => return false,
                }
                let Some(next) = op.get_out() else { return false };
                // A variable of the program can be read by others.
                if data.vbank().get(next).is_none_or(|v| v.is_persist() || v.is_addr_tied()) {
                    return false;
                }
                if seen.insert(next) {
                    work.push(next);
                }
            }
        }
        read
    }
}

/// The value of `vn` when no pointer register has a write in flight at the entry, if that
/// decides it.
fn value(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<u64> {
    use OpCode::*;
    let v = data.vbank().get(vn)?;
    let mask = calc_mask(v.get_size());
    if v.is_constant() {
        return Some(v.get_offset());
    }
    if v.is_input() {
        let name = data.get_arch().translate().get_register_name(v.get_space(), v.get_offset(), v.get_size());
        return matches!(name.as_str(), "pendingP0" | "pendingP1").then_some(0);
    }
    if depth == 0 || v.get_size() > 8 {
        return None;
    }
    let op = data.obank().get(v.get_def()?)?;
    let input = |slot| op.get_in(slot).and_then(|vn| value(data, vn, depth - 1));
    let both = |f: fn(u64, u64) -> u64| Some(f(input(0)?, input(1)?) & mask);
    match op.code() {
        CPUI_COPY | CPUI_CAST | CPUI_INT_ZEXT => input(0),
        CPUI_INT_AND | CPUI_BOOL_AND => {
            let (a, b) = (input(0), input(1));
            if a == Some(0) || b == Some(0) { Some(0) } else { Some(a? & b?) }
        }
        CPUI_INT_OR | CPUI_BOOL_OR => both(|a, b| a | b),
        CPUI_INT_XOR | CPUI_BOOL_XOR => both(|a, b| a ^ b),
        CPUI_BOOL_NEGATE => input(0).map(|a| a ^ 1),
        CPUI_INT_EQUAL => both(|a, b| u64::from(a == b)),
        CPUI_INT_NOTEQUAL => both(|a, b| u64::from(a != b)),
        CPUI_INT_RIGHT => both(|a, b| a.checked_shr(b as u32).unwrap_or(0)),
        CPUI_SUBPIECE => both(|a, b| a.checked_shr(8 * b as u32).unwrap_or(0)),
        _ => None,
    }
}
