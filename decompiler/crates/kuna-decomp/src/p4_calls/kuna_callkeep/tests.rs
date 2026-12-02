//! Tests for the memory-write evidence and the call-tree union. The tree walk
//! itself needs a translator; it is pinned end to end by
//! `tests/stages/kuna-callkeep.xml` and the `callkeep_round_trip` CLI test.

use super::*;

/// The register space is index 1 here, `ram` index 2.
const REG: int4 = 1;
const RAM: int4 = 2;

#[test]
fn a_store_or_a_direct_memory_operand_is_a_memory_write() {
    let flags_only = CalleeReturnWrites::from_parts(vec![(REG, 0x200, 1)], Vec::new(), true);
    assert!(!wrote_memory(&flags_only, REG), "flags live beside the return register");
    let stored = CalleeReturnWrites::from_parts(vec![(REG, 0x200, 1)], vec![RAM], true);
    assert!(wrote_memory(&stored, REG));
    let direct = CalleeReturnWrites::from_parts(vec![(REG, 0x200, 1), (RAM, 0x4014, 4)], Vec::new(), true);
    assert!(wrote_memory(&direct, REG), "x86 lifts `add [rip+X],edi` to a ram varnode");
}

#[test]
fn a_tree_is_the_union_of_its_bodies_and_complete_only_if_each_is() {
    let mut tree = CalleeReturnWrites::empty_union();
    tree.absorb(&CalleeReturnWrites::from_parts(vec![(REG, 0x38, 8)], vec![RAM], true));
    tree.absorb(&CalleeReturnWrites::from_parts(vec![(REG, 0x00, 4)], Vec::new(), true));
    assert!(tree.is_complete());
    assert_eq!(tree.instruction_count(), 4);
    assert!(tree.written_ranges().contains(&(REG, 0x00, 4)), "a nested body's write is the tree's");
    assert_eq!(tree.store_spaces(), &[RAM]);
    tree.absorb(&CalleeReturnWrites::from_parts(Vec::new(), Vec::new(), false));
    assert!(!tree.is_complete(), "one incomplete body leaves the tree proving nothing");
}
