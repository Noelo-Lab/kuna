//! (kuna `carmelc tasking`) A Carmel condition selects one bit of an eight-bit table by up to
//! three flags: `(ctbl >> ((a << 2) | (b << 1) | c)) & 1`. With a known table that
//! is a Boolean function of the flags. Write it as one, if each flag is needed only once.

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_base::error::KunaResult;
use kuna_num::opcodes::OpCode::{self, *};

pub(crate) const RULE: RuleRow = RuleRow {
    name: "carmelcondition",
    group: "analysis",
    ctor: || Box::new(Condition),
};

struct Condition;

/// Operations followed from the count to its flags.
const MAX_DEPTH: u32 = 8;

/// Split `vn` into single bits at different places. False if it is anything else.
fn bits(data: &Funcdata, vn: VarnodeId, shift: u64, depth: u32, out: &mut Vec<(VarnodeId, u64)>) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() && v.get_offset() == 0 { return true; }
    let def = v.get_def().and_then(|id| data.obank().get(id)).filter(|_| depth < MAX_DEPTH);
    if let Some(op) = def {
        let input = |i| op.get_in(i).unwrap();
        match op.code() {
            CPUI_INT_OR | CPUI_INT_ADD | CPUI_INT_XOR => {
                return bits(data, input(0), shift, depth + 1, out) && bits(data, input(1), shift, depth + 1, out);
            }
            CPUI_INT_LEFT => {
                let Some(count) = data.vbank().get(input(1)).filter(|c| c.is_constant()) else { return false };
                return count.get_offset() < 8 && bits(data, input(0), shift + count.get_offset(), depth + 1, out);
            }
            CPUI_INT_ZEXT => return bits(data, input(0), shift, depth + 1, out),
            _ => {}
        }
    }
    let single = v.get_nz_mask() == 1 && !v.is_constant() && !v.is_free();
    if !single || out.len() == 3 || shift > 7 || out.iter().any(|&(_, at)| at == shift) { return false; }
    out.push((vn, shift));
    true
}

/// A function of the flags in `Node`s, each of them used once.
enum Node {
    Constant(bool),
    Flag(usize, bool),
    /// The operation on a flag, or on its complement, and the rest.
    Pair(OpCode, usize, bool, Box<Node>),
}

/// `table` has the value for each choice of the flags in `flags`, the first one as bit 0.
fn node(table: &[bool], flags: &[usize]) -> Option<Node> {
    if table.iter().all(|&value| value == table[0]) { return Some(Node::Constant(table[0])); }
    let half = |k: usize, side: bool| -> Vec<bool> {
        table.iter().enumerate().filter(|(i, _)| (i >> k & 1 != 0) == side).map(|(_, &value)| value).collect()
    };
    let rest = |k: usize| -> Vec<usize> { flags.iter().copied().enumerate().filter(|&(i, _)| i != k).map(|(_, flag)| flag).collect() };
    for k in 0..flags.len() {
        if half(k, false) == half(k, true) { return node(&half(k, false), &rest(k)); }
    }
    if let [flag] = flags { return Some(Node::Flag(*flag, table[0])); }
    for (k, &flag) in flags.iter().enumerate() {
        let (clear, set) = (half(k, false), half(k, true));
        let whole = |side: &[bool], value| side.iter().all(|&v| v == value);
        let (code, inverted, other) = if whole(&clear, false) { (CPUI_INT_AND, false, set) }
            else if whole(&set, false) { (CPUI_INT_AND, true, clear) }
            else if whole(&clear, true) { (CPUI_INT_OR, true, set) }
            else if whole(&set, true) { (CPUI_INT_OR, false, clear) }
            else if clear.iter().zip(&set).all(|(a, b)| a != b) { (CPUI_INT_XOR, false, clear) }
            else { continue };
        if let Some(other) = node(&other, &rest(k)) { return Some(Node::Pair(code, flag, inverted, Box::new(other))); }
    }
    None
}

struct Build<'a> { data: &'a mut Funcdata, before: OpId, flags: Vec<VarnodeId>, boolean: bool, size: i32 }

impl Build<'_> {
    fn op(&mut self, code: OpCode, inputs: &[VarnodeId], size: i32) -> KunaResult<VarnodeId> {
        let addr = self.data.obank().get(self.before).unwrap().get_addr().clone();
        let op = self.data.new_op(inputs.len() as i32, addr);
        self.data.op_set_opcode_code(op, code);
        for (slot, &input) in inputs.iter().enumerate() { self.data.op_set_input(op, input, slot as i32)?; }
        let out = self.data.new_unique_out(size, op)?;
        self.data.op_insert_before(op, self.before);
        Ok(out)
    }

    fn flag(&mut self, flag: usize, inverted: bool) -> KunaResult<VarnodeId> {
        let mut vn = self.flags[flag];
        if self.boolean {
            return if inverted { self.op(CPUI_BOOL_NEGATE, &[vn], 1) } else { Ok(vn) };
        }
        let size = self.data.vbank().get(vn).unwrap().get_size();
        if size < self.size { vn = self.op(CPUI_INT_ZEXT, &[vn], self.size)?; }
        if size > self.size {
            let low = self.data.new_constant(4, 0);
            vn = self.op(CPUI_SUBPIECE, &[vn, low], self.size)?;
        }
        if !inverted { return Ok(vn); }
        let one = self.data.new_constant(self.size, 1);
        self.op(CPUI_INT_XOR, &[vn, one], self.size)
    }

    fn node(&mut self, node: &Node) -> KunaResult<VarnodeId> {
        let size = if self.boolean { 1 } else { self.size };
        match node {
            Node::Constant(value) => Ok(self.data.new_constant(size, u64::from(*value))),
            Node::Flag(flag, inverted) => self.flag(*flag, *inverted),
            Node::Pair(code, flag, inverted, rest) => {
                let left = self.flag(*flag, *inverted)?;
                let right = self.node(rest)?;
                let code = match code {
                    CPUI_INT_AND if self.boolean => CPUI_BOOL_AND,
                    CPUI_INT_OR if self.boolean => CPUI_BOOL_OR,
                    CPUI_INT_XOR if self.boolean => CPUI_BOOL_XOR,
                    code => *code,
                };
                self.op(code, &[left, right], size)
            }
        }
    }
}

/// The function that `op` computes, its flags, and the size of its result.
fn source(data: &Funcdata, op: OpId) -> Option<(Node, Vec<VarnodeId>, i32)> {
    let and = data.obank().get(op)?;
    let constant = |v: VarnodeId| data.vbank().get(v).filter(|v| v.is_constant()).map(|v| v.get_offset());
    if constant(and.get_in(1)?)? != 1 { return None; }
    let size = data.vbank().get(and.get_out()?)?.get_size();
    let shift = data.obank().get(data.vbank().get(and.get_in(0)?)?.get_def()?)?;
    if !matches!(shift.code(), CPUI_INT_RIGHT | CPUI_INT_SRIGHT) || size > 4 { return None; }
    let table = constant(shift.get_in(0)?)?;
    if shift.code() == CPUI_INT_SRIGHT && table >> (8 * size - 1) != 0 { return None; }
    let mut found = Vec::new();
    if !bits(data, shift.get_in(1)?, 0, 0, &mut found) || found.is_empty() { return None; }
    let values: Vec<bool> = (0..1usize << found.len()).map(|choice| {
        let count: u64 = found.iter().enumerate().map(|(i, &(_, at))| (choice as u64 >> i & 1) << at).sum();
        count < 64 && table >> count & 1 != 0
    }).collect();
    let order: Vec<usize> = (0..found.len()).collect();
    Some((node(&values, &order)?, found.into_iter().map(|(flag, _)| flag).collect(), size))
}

impl Rule for Condition {
    fn get_op_list(&self) -> Vec<OpCode> { vec![CPUI_INT_AND] }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Condition))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        if !data.get_arch().tasking_c { return 0; }
        let Some((node, flags, size)) = source(data, op) else { return 0 };
        let boolean = flags.iter().all(|&flag| {
            let v = data.vbank().get(flag).unwrap();
            v.get_size() == 1 && v.get_def().and_then(|id| data.obank().get(id)).is_some_and(|op| op.is_bool_output())
        });
        let mut build = Build { data: &mut *data, before: op, flags, boolean, size };
        let Ok(value) = build.node(&node) else { return 0 };
        let same = data.vbank().get(value).unwrap().get_size() == size;
        data.op_remove_input(op, 1);
        data.op_set_opcode_code(op, if same { CPUI_COPY } else { CPUI_INT_ZEXT });
        data.op_set_input(op, value, 0).unwrap();
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(node: &Node, flags: usize) -> bool {
        match node {
            Node::Constant(value) => *value,
            Node::Flag(flag, inverted) => (flags >> flag & 1 != 0) != *inverted,
            Node::Pair(code, flag, inverted, rest) => {
                let (a, b) = ((flags >> flag & 1 != 0) != *inverted, value(rest, flags));
                match code { CPUI_INT_AND => a && b, CPUI_INT_OR => a || b, _ => a != b }
            }
        }
    }

    /// Every table, and the ones that need a flag twice stay a table.
    #[test]
    fn a_function_agrees_with_its_table() {
        let mut kept = 0;
        for table in 0u32..256 {
            let values: Vec<bool> = (0..8).map(|i| table >> i & 1 != 0).collect();
            match node(&values, &[0, 1, 2]) {
                Some(node) => (0..8).for_each(|flags| assert_eq!(value(&node, flags), values[flags], "{table:#x} {flags}")),
                None => kept += 1,
            }
        }
        assert!(node(&[0, 1, 0, 1, 0, 0, 1, 1].map(|v| v != 0), &[0, 1, 2]).is_none(), "a choice between two flags");
        assert!(kept < 128, "{kept}");
    }
}
