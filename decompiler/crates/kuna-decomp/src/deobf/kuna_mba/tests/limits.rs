use super::super::lowbits::{Attempts, READINGS};
use super::super::normal::MAX_FACTORS;
use super::*;

const DOUBLINGS: usize = 40;

fn repeated_square(arena: &mut Arena) -> ExprId {
    let leaf = arena.leaf();
    (0..DOUBLINGS).fold(leaf, |e, _| arena.bin(BinOp::Mul, e, e))
}

#[test]
fn a_sum_of_shared_sums_is_walked_once_per_value() {
    for (last, meets) in [(BinOp::Xor, false), (BinOp::Add, true)] {
        let mut algebra = Algebra::new(u64::MAX);
        let arena = &mut algebra.arena;
        let (mut a, mut b) = (arena.leaf(), arena.leaf());
        for _ in 0..60 {
            (a, b) = (b, arena.bin(BinOp::Add, a, b));
        }
        let leaf = arena.leaf();
        let complement = arena.not(leaf);
        let other = arena.bin(last, a, complement);
        let sum = arena.bin(BinOp::Add, b, other);
        let root = arena.not(sum);
        assert_eq!(
            algebra.complements_meet_through_a_sum(root),
            meets,
            "{last:?}"
        );
    }
}

#[test]
fn a_product_stops_growing_at_the_most_factors() {
    let mut algebra = Algebra::new(u64::MAX);
    let leaf = algebra.arena.leaf();
    let mut power = algebra.atom_poly(leaf, &mut Vec::new()).unwrap();
    let mut factors = 1;
    while let Some(square) = power.clone().times(power, u64::MAX) {
        power = square;
        factors *= 2;
        assert!(factors <= MAX_FACTORS);
    }
    assert_eq!(factors, MAX_FACTORS);
}

#[test]
fn a_value_squared_again_and_again_has_a_small_form() {
    let mut arena = Arena::new(u64::MAX);
    let root = repeated_square(&mut arena);
    for reading in READINGS {
        assert!(Attempts::new(u64::MAX, reading)
            .form_or_start_over(&arena, root)
            .is_some());
    }
}

#[test]
fn a_printed_size_beyond_its_type_is_the_largest() {
    let mut algebra = Algebra::new(u64::MAX);
    let root = repeated_square(&mut algebra.arena);
    assert_eq!(algebra.printed_size(root), u32::MAX);
}

#[test]
fn an_extension_that_cannot_be_read_into_is_not_counted_as_expanded() {
    let mut s = Sample::on_the_stack(4);
    let stack_pointer = s.vars[3];
    let wide = insert(&mut s.fd, s.anchor, CPUI_INT_ZEXT, 8, &[stack_pointer]);
    let mut tree = Tree::new(8, Method::Full);
    tree.import(&s.fd, wide, 0);
    assert!(tree.expanded.is_empty());
}

#[test]
fn a_tree_rejected_where_it_was_respelled_before_is_still_respelled_elsewhere() {
    let mut s = Sample::new(4, 1);
    let root = s.build("(a ^ #7) + #80000000");
    let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
    let vars = s.vars.clone();
    let mut rule = RuleMba::new("analysis");
    rule.respelled.insert(op);
    assert!(check(&mut s.fd, &mut rule, root, &vars).is_none());
    rule.respelled.clear();
    assert!(check(&mut s.fd, &mut rule, root, &vars).is_some());
}

#[test]
fn a_full_flip_is_spelled_as_a_complement_within_the_work_budget_only() {
    for (spent, code) in [(0, CPUI_INT_NEGATE), (stage::MAX_WORK, CPUI_INT_XOR)] {
        let mut s = Sample::new(4, 1);
        let root = s.build("a ^ #ffffffff");
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        s.fd.kuna_mba_work.set(spent);
        RuleMba::last("analysis").apply_op(op, &mut s.fd);
        assert_eq!(s.fd.obank().get(op).unwrap().code(), code);
    }
}
