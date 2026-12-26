use kuna_num::opcodes::OpCode::*;

use super::super::super::kuna_residuerules::tests::{fixture_in, input, k, Rng};
use super::super::super::kuna_residuerules::{insert, same_value};
use super::*;

#[test]
fn values_share_a_class_exactly_when_comparing_them_pairwise_calls_them_the_same() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut same, mut different) = (0, 0);
    for _ in 0..40 {
        let (mut fd, anchor) = fixture_in(|_| {});
        let mut pool: Vec<[VarnodeId; 2]> =
            (1..3).map(|i| [input(&mut fd, 4, 0x100 * i); 2]).collect();
        for _ in 0..60 {
            let recent = pool.len().min(5) as u64;
            let a = pool[pool.len() - 1 - rng.below(recent) as usize];
            let b = pool[rng.below(pool.len() as u64) as usize];
            let code = [
                CPUI_INT_ADD,
                CPUI_INT_XOR,
                CPUI_INT_AND,
                CPUI_INT_SUB,
                CPUI_INT_RIGHT,
                CPUI_INT_NEGATE,
            ][rng.below(6) as usize];
            let swapped = commutative(code) && rng.below(2) == 0;
            let by = 1 + rng.below(2);
            let made = std::array::from_fn(|copy| {
                let other = match code {
                    CPUI_INT_RIGHT => k(&mut fd, 4, by),
                    _ => b[copy],
                };
                let mut inputs = [a[copy], other];
                if swapped && copy == 1 {
                    inputs.reverse();
                }
                let read = if code == CPUI_INT_NEGATE { 1 } else { 2 };
                insert(&mut fd, anchor, code, 4, &inputs[..read])
            });
            pool.push(made);
        }
        let mut classes = Classes::default();
        let values: Vec<VarnodeId> = pool.into_iter().flatten().collect();
        for &a in &values {
            for &b in &values {
                let shared = classes.of(&fd, a) == classes.of(&fd, b);
                assert_eq!(shared, same_value(&fd, a, b, SAME_DEPTH));
                same += usize::from(shared && a != b);
                different += usize::from(!shared);
            }
        }
    }
    assert!(same > 1000, "{same} pairs of separate values are the same");
    assert!(different > 1000, "{different} pairs differ");
}

#[test]
fn unrolled_rounds_are_classed_in_one_step_for_each_value_and_depth() {
    let (mut fd, anchor) = fixture_in(|_| {});
    let mut pair = [input(&mut fd, 4, 0x100), input(&mut fd, 4, 0x200)];
    let mut values = pair.to_vec();
    for _ in 0..40 {
        let [x, y] = pair;
        let sum = insert(&mut fd, anchor, CPUI_INT_ADD, 4, &[x, y]);
        let other = insert(&mut fd, anchor, CPUI_INT_XOR, 4, &[x, y]);
        let next = insert(&mut fd, anchor, CPUI_INT_ADD, 4, &[sum, other]);
        let last = insert(&mut fd, anchor, CPUI_INT_XOR, 4, &[sum, next]);
        values.extend([sum, other, next, last]);
        pair = [next, last];
    }
    let mut classes = Classes::default();
    for &vn in values.iter().chain(&values) {
        classes.of(&fd, vn);
    }
    assert!(
        classes.shaped <= values.len() * (SAME_DEPTH as usize + 1),
        "{} steps for {} values",
        classes.shaped,
        values.len()
    );
}
