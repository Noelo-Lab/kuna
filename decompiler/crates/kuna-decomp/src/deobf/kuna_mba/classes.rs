use kuna_num::opcodes::OpCode;

use super::super::kuna_residuerules::{
    commutative, constant_value, def_of, pure, size, SAME_DEPTH,
};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Class(u32);

#[derive(PartialEq, Eq, Hash)]
enum Shape {
    Constant(i32, u64),
    Itself(VarnodeId),
    Computed(i32, OpCode, Vec<Class>),
}

#[derive(Default)]
pub(super) struct Classes {
    of_shape: FxHashMap<Shape, Class>,
    of_value: FxHashMap<(VarnodeId, u32), Class>,
    #[cfg(test)]
    shaped: usize,
}

impl Classes {
    pub(super) fn of(&mut self, data: &Funcdata, vn: VarnodeId) -> Class {
        self.at_depth(data, vn, SAME_DEPTH)
    }

    fn at_depth(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Class {
        if let Some(&known) = self.of_value.get(&(vn, depth)) {
            return known;
        }
        let shape = match constant_value(data, vn) {
            Some(value) => Shape::Constant(size(data, vn), value),
            None => self.computed(data, vn, depth).unwrap_or(Shape::Itself(vn)),
        };
        let next = Class(self.of_shape.len() as u32);
        let class = *self.of_shape.entry(shape).or_insert(next);
        self.of_value.insert((vn, depth), class);
        #[cfg(test)]
        {
            self.shaped += 1;
        }
        class
    }

    fn computed(&mut self, data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<Shape> {
        let below = depth.checked_sub(1)?;
        let (code, inputs) = def_of(data, vn).filter(|&(code, _)| pure(code))?;
        let mut read: Vec<Class> = inputs
            .iter()
            .map(|&input| self.at_depth(data, input, below))
            .collect();
        if read.len() == 2 && commutative(code) {
            read.sort_unstable();
        }
        Some(Shape::Computed(size(data, vn), code, read))
    }
}

#[cfg(test)]
mod tests;
