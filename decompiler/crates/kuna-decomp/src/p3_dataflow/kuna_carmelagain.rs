//! (kuna `carmelc tasking`) A branch that asks again what a branch above it decided.
//!
//! The lift lands a pair of stores with two tests of their number: none, and only one. Where that
//! number is never two, the second test is the first one negated. The value ranges
//! (`kuna_rangepredicate.rs`) decide it too, but not over a word of a global, which a device can
//! change between two reads. Here nothing is read twice: both branches ask the one value that was
//! computed once. This has to see the condition before its negation is distributed.

use crate::action::{ActionGroupList, Rule};
use crate::context::OpId;
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_num::opcodes::OpCode::{self, CPUI_CBRANCH};

pub(crate) const RULE: RuleRow = RuleRow { name: "carmelagain", group: "analysis", ctor: || Box::new(Again) };

struct Again;

impl Rule for Again {
    fn get_op_list(&self) -> Vec<OpCode> { vec![CPUI_CBRANCH] }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Again))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        if !data.get_arch().tasking_c || data.is_jumptable_recovery_on() { return 0; }
        let Some(value) = crate::kuna_rangepredicate::decided_above(data, op) else { return 0 };
        let value = data.new_constant(1, u64::from(value));
        data.op_set_input(op, value, 1).unwrap();
        1
    }
}
