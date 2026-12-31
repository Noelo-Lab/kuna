use kuna_num::opcodes::OpCode;
use smallvec::SmallVec;

use super::super::kuna_residuerules::{commutative, constant_value, pure, size, SAME_DEPTH};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;
use crate::op::PcodeOp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Class {
    Constant(i32, u64),
    Itself(VarnodeId),
    Computed(u32),
}

#[derive(PartialEq, Eq, Hash)]
struct Shape {
    size: i32,
    code: OpCode,
    read: SmallVec<[Class; 2]>,
}

fn divides(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_SDIV | OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM
    )
}

fn comparable_def(data: &Funcdata, vn: VarnodeId) -> Option<&PcodeOp> {
    let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    let is_complete = || (0..op.num_input()).all(|i| op.get_in(i).is_some());
    ((pure(op.code()) || divides(op.code())) && is_complete()).then_some(op)
}

#[derive(Default)]
pub(crate) struct Classes {
    of_shape: FxHashMap<Shape, Class>,
    of_value: FxHashMap<(VarnodeId, u32), Class>,
    #[cfg(test)]
    shaped: usize,
}

impl Classes {
    pub(crate) fn of(&mut self, data: &Funcdata, vn: VarnodeId) -> Class {
        self.at_depth(data, vn, SAME_DEPTH)
    }

    pub(super) fn values_read(&self) -> impl Iterator<Item = VarnodeId> + '_ {
        self.of_value.keys().map(|&(vn, _)| vn)
    }

    fn at_depth(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Class {
        if let Some(value) = constant_value(data, vn) {
            return Class::Constant(size(data, vn), value);
        }
        let Some(below) = depth.checked_sub(1) else {
            return Class::Itself(vn);
        };
        let Some(op) = comparable_def(data, vn) else {
            return Class::Itself(vn);
        };
        if let Some(&known) = self.of_value.get(&(vn, depth)) {
            return known;
        }
        let mut read: SmallVec<[Class; 2]> = (0..op.num_input())
            .filter_map(|i| op.get_in(i))
            .map(|input| self.at_depth(data, input, below))
            .collect();
        if read.len() == 2 && commutative(op.code()) {
            read.sort_unstable();
        }
        let shape = Shape {
            size: size(data, vn),
            code: op.code(),
            read,
        };
        let next = Class::Computed(self.of_shape.len() as u32);
        let class = *self.of_shape.entry(shape).or_insert(next);
        self.of_value.insert((vn, depth), class);
        #[cfg(test)]
        {
            self.shaped += 1;
        }
        class
    }
}

#[cfg(test)]
mod tests;
