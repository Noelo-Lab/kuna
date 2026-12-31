use super::*;
use crate::ruleaction_3::{RuleMultiCollapse, RulePropagateCopy};

fn identity_of_a_merged_value() -> (Sample, VarnodeId, VarnodeId) {
    let mut s = Sample::new(4, 3);
    let (first, second, other) = (s.vars[0], s.vars[1], s.vars[2]);
    let merged = s.op(CPUI_MULTIEQUAL, &[first, second]);
    s.vars = vec![merged, other];
    let root = s.build("(a & b) + (a & ~b)");
    (s, merged, root)
}

fn with_ways_into_the_block(s: &mut Sample, ways: usize) {
    let graph = s.fd.bblocks_ref().root.unwrap();
    let block = s.fd.obank().get(s.anchor).unwrap().get_parent().unwrap();
    for _ in 0..ways {
        let way = s.fd.bblocks_mut().new_block_basic(graph);
        s.fd.bblocks_mut().add_edge(way, block);
    }
}

fn simplify(s: &mut Sample, root: VarnodeId) {
    let rewritten = check(&mut s.fd, &mut RuleMba::new("analysis"), root, &s.vars);
    assert_eq!(rewritten, Some(CPUI_COPY));
}

fn def(s: &Sample, vn: VarnodeId) -> OpId {
    s.fd.vbank().get(vn).unwrap().get_def().unwrap()
}

fn input_of(s: &Sample, op: OpId, slot: i32) -> VarnodeId {
    s.fd.obank().get(op).unwrap().get_in(slot).unwrap()
}

fn propagate_and_collapse(s: &mut Sample, merge: VarnodeId) {
    let merge = def(s, merge);
    while RulePropagateCopy.apply_op(merge, &mut s.fd) != 0 {}
    RuleMultiCollapse::default().apply_op(merge, &mut s.fd);
}

#[test]
fn a_copy_of_a_merged_value_stays_in_front_of_another_merge() {
    let (mut s, _, root) = identity_of_a_merged_value();
    let next = s.op(CPUI_MULTIEQUAL, &[root, s.vars[1]]);
    with_ways_into_the_block(&mut s, 2);
    simplify(&mut s, root);
    let next = def(&s, next);
    assert_eq!(RulePropagateCopy.apply_op(next, &mut s.fd), 0);
    assert_eq!(input_of(&s, next, 0), root);
}

#[test]
fn a_merge_of_a_value_with_its_own_copy_is_that_value() {
    let (mut s, merged, root) = identity_of_a_merged_value();
    let next = s.op(CPUI_MULTIEQUAL, &[merged, root]);
    let reader = s.op(CPUI_INT_DIV, &[next, s.vars[1]]);
    with_ways_into_the_block(&mut s, 2);
    simplify(&mut s, root);
    propagate_and_collapse(&mut s, next);
    assert_eq!(input_of(&s, def(&s, reader), 0), merged);
}

#[test]
fn a_chain_of_merges_of_one_value_is_that_value() {
    let (mut s, merged, root) = identity_of_a_merged_value();
    let same = s.op(CPUI_MULTIEQUAL, &[merged, merged]);
    let next = s.op(CPUI_MULTIEQUAL, &[same, root]);
    with_ways_into_the_block(&mut s, 2);
    simplify(&mut s, root);
    let next = def(&s, next);
    assert_eq!(RulePropagateCopy.apply_op(next, &mut s.fd), 1);
    assert_eq!(input_of(&s, next, 1), merged);
}

#[test]
fn two_copies_of_a_merged_value_are_propagated_once_both_are_rewritten() {
    let (mut s, merged, first) = identity_of_a_merged_value();
    let second = s.build("(a | b) - (~a & b)");
    let next = s.op(CPUI_MULTIEQUAL, &[merged, first, second]);
    let reader = s.op(CPUI_INT_DIV, &[next, s.vars[1]]);
    with_ways_into_the_block(&mut s, 3);
    simplify(&mut s, first);
    propagate_and_collapse(&mut s, next);
    assert_eq!(input_of(&s, def(&s, next), 1), first);
    simplify(&mut s, second);
    propagate_and_collapse(&mut s, next);
    assert_eq!(input_of(&s, def(&s, reader), 0), merged);
}

#[test]
fn a_copy_of_a_merged_value_is_propagated_into_an_operation() {
    let (mut s, merged, root) = identity_of_a_merged_value();
    let next = s.op(CPUI_INT_DIV, &[root, s.vars[1]]);
    simplify(&mut s, root);
    let next = def(&s, next);
    assert_eq!(RulePropagateCopy.apply_op(next, &mut s.fd), 1);
    assert_eq!(input_of(&s, next, 0), merged);
}

#[test]
fn a_loop_value_rewritten_to_itself_is_propagated() {
    let (mut s, merged, root) = identity_of_a_merged_value();
    let merge = def(&s, merged);
    s.fd.op_set_input(merge, root, 1).unwrap();
    with_ways_into_the_block(&mut s, 2);
    simplify(&mut s, root);
    assert_eq!(RulePropagateCopy.apply_op(merge, &mut s.fd), 1);
    assert_eq!(input_of(&s, merge, 1), merged);
}

#[test]
fn a_later_tree_reads_through_the_copy_that_stays() {
    let (mut s, merged, root) = identity_of_a_merged_value();
    s.op(CPUI_MULTIEQUAL, &[root, s.vars[1]]);
    simplify(&mut s, root);
    let difference = s.op(CPUI_INT_XOR, &[root, merged]);
    assert_eq!(s.simplified(difference).as_deref(), Some("#0"));
}
