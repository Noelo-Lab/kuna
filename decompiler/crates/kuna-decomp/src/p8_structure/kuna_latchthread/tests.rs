use slotmap::KeyData;

use super::*;

fn leaf(n: u64) -> Ex {
    Ex::Leaf(VarnodeId::from(KeyData::from_ffi(n | (1 << 32))))
}

fn k(size: i32, v: u64) -> Ex {
    Ex::Const(size, v)
}

fn op(code: OpCode, size: i32, args: Vec<Ex>) -> Ex {
    Ex::Op(code, size, args)
}

#[test]
fn a_comparison_and_its_complement_are_told_apart() {
    use OpCode::*;
    let lt = op(CPUI_INT_LESS, 1, vec![leaf(1), leaf(2)]);
    let ge = op(CPUI_INT_LESSEQUAL, 1, vec![leaf(2), leaf(1)]);
    assert!(complements(&lt, &ge));
    assert!(!same(&lt, &ge));
    let eq = op(CPUI_INT_EQUAL, 1, vec![leaf(1), leaf(2)]);
    let ne = op(CPUI_INT_NOTEQUAL, 1, vec![leaf(2), leaf(1)]);
    assert!(complements(&eq, &ne));
    assert!(same(&eq, &op(CPUI_INT_EQUAL, 1, vec![leaf(2), leaf(1)])));
    // A value outside SSA form equals nothing, itself included.
    let free = op(CPUI_INT_EQUAL, 1, vec![Ex::Free, k(8, 0)]);
    assert!(!same(&free, &free.clone()));
}

#[test]
fn a_fact_implies_the_same_test_its_complement_or_a_folded_test() {
    use OpCode::*;
    let c = leaf(1);
    let goal = op(CPUI_INT_NOTEQUAL, 1, vec![c.clone(), k(1, 0)]);
    // `c == '&'` makes `c != 0` true.
    let amp = op(CPUI_INT_EQUAL, 1, vec![c.clone(), k(1, 0x26)]);
    assert!(implied(&[(amp.clone(), true)], &goal, true));
    assert!(!implied(&[(amp.clone(), false)], &goal, true));
    // The same test, and its negation through BOOL_NEGATE.
    assert!(implied(&[(goal.clone(), true)], &goal, true));
    let not = op(CPUI_BOOL_NEGATE, 1, vec![goal.clone()]);
    assert!(implied(&[(not, false)], &goal, true));
    // `c == 0` makes it false, not true.
    let zero = op(CPUI_INT_EQUAL, 1, vec![c.clone(), k(1, 0)]);
    assert!(implied(&[(zero.clone(), true)], &goal, false));
    assert!(!implied(&[(zero, true)], &goal, true));
    // No fact about another value proves anything.
    let other = op(CPUI_INT_EQUAL, 1, vec![leaf(2), k(1, 0x26)]);
    assert!(!implied(&[(other, true)], &goal, true));
}

#[test]
fn constant_tests_fold_by_size_and_sign() {
    use OpCode::*;
    // (char)0xff < 1 signed holds; unsigned it does not.
    let s = op(CPUI_INT_SLESS, 1, vec![k(1, 0xff), k(1, 1)]);
    let u = op(CPUI_INT_LESS, 1, vec![k(1, 0xff), k(1, 1)]);
    assert_eq!(eval(&s, &[]), Some(1));
    assert_eq!(eval(&u, &[]), Some(0));
    // 0xff + 1 wraps to 0 in one byte.
    let sum = op(CPUI_INT_ADD, 1, vec![k(1, 0xff), k(1, 1)]);
    assert_eq!(eval(&op(CPUI_INT_EQUAL, 1, vec![sum, k(1, 0)]), &[]), Some(1));
    // A leaf does not fold without a binding.
    assert_eq!(eval(&op(CPUI_INT_ADD, 8, vec![leaf(3), k(8, 1)]), &[]), None);
    assert_eq!(eval(&op(CPUI_INT_ADD, 8, vec![leaf(3), k(8, 1)]), &[(leaf(3), 4)]), Some(5));
}
