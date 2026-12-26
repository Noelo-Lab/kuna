use super::*;

fn depth(fixed: i64, unknown: &[(int4, i64)]) -> Depth {
    Depth { fixed, unknown: unknown.iter().copied().collect() }
}

fn set(depths: &[Depth]) -> BTreeSet<Depth> {
    depths.iter().cloned().collect()
}

/// What [`solve`] finds when every path to a `ret` calls the callees it names.
fn solved(returns: &[Depth], joins: &[Depth], lowered: &[Depth]) -> Option<Vec<(int4, i64)>> {
    let returns = returns.iter().map(|depth| (depth.clone(), true)).collect();
    let depths = Depths { returns, joins: set(joins), lowered: set(lowered), ..Depths::default() };
    solve(&depths).map(|found| found.into_iter().collect())
}

#[test]
fn a_return_with_one_unknown_callee_gives_its_pop() {
    // Two pushes left on the stack, by one call or by two calls of the same callee.
    assert_eq!(solved(&[depth(-8, &[(0, 1)])], &[], &[]), Some(vec![(0, 8)]));
    assert_eq!(solved(&[depth(-8, &[(0, 2)])], &[], &[]), Some(vec![(0, 4)]));
}

#[test]
fn nothing_left_on_the_stack_means_nobody_popped() {
    let none = Some(vec![(0, 0), (3, 0)]);
    assert_eq!(solved(&[depth(0, &[(0, 1), (3, 2)])], &[], &[]), none);
    assert_eq!(solved(&[depth(0, &[])], &[depth(0, &[(0, -1), (3, -2)])], &[]), none);
}

#[test]
fn callees_that_share_an_equation_have_no_answer() {
    let ret = depth(-20, &[(0, 1), (1, 1)]);
    assert_eq!(solved(&[ret.clone()], &[], &[]), None);
    // Nor is one answer put into another equation.
    assert_eq!(solved(&[ret, depth(-12, &[(1, 1)])], &[], &[]), None);
    assert_eq!(solved(&[], &[depth(0, &[(0, 1), (1, -1)])], &[]), None);
}

#[test]
fn a_join_alone_proves_no_pop_of_arguments() {
    // `push 1; call fail` before a join; `push eax; call quiet; push ecx; call fail` before the next.
    let joins = [depth(-4, &[(0, 1)]), depth(-8, &[(0, 1), (1, 1)])];
    assert_eq!(solved(&[depth(0, &[])], &joins, &[]), None);
    assert_eq!(solved(&[depth(0, &[])], &joins[..1], &[]), None);
    // A `ret` past the same callee confirms the join.
    assert_eq!(solved(&[depth(-4, &[(0, 1)])], &joins[..1], &[]), Some(vec![(0, 4)]));
}

#[test]
fn a_callee_some_path_does_not_call_has_no_pop_of_arguments() {
    // `push eax; call quiet; call die` before a block that returns: `die` never returns, so its path is no path. The
    // block is entered first by that path, or first by the other one.
    let (past_die, other) = (depth(-4, &[(0, 1)]), depth(0, &[]));
    for (first, second) in [(&past_die, &other), (&other, &past_die)] {
        let depths =
            Depths { returns: [(first.clone(), false)].into(), joins: set(&[second.minus(first)]), ..Depths::default() };
        assert_eq!(solve(&depths), None);
    }
}

#[test]
fn a_return_to_a_pushed_register_proves_nothing() {
    // `push 7; call quiet; add esp,4; push eax; ret`: with a pop of 4, `push eax` would write the return address.
    assert_eq!(solved(&[depth(-4, &[(0, 1)])], &[], &[depth(0, &[(0, 1)])]), None);
}

#[test]
fn a_return_that_may_read_a_written_slot_proves_nothing() {
    // `push x; call f; ret` ends in a jump to `x` when `f` pops nothing.
    let ret = depth(-4, &[(0, 1)]);
    let found = |written: i64, restored: &[Depth]| {
        let (returns, written) = ([(ret.clone(), true)].into(), [written].into());
        solve(&Depths { returns, restored: set(restored), written, ..Depths::default() })
    };
    assert_eq!(found(-4, &[]), None);
    // `push ebx; push x; call f; pop ebx; ret` gives `ebx` back only when `f` pops `x`.
    assert_eq!(found(-4, &[ret.clone()]), Some([(0, 4)].into()));
    // Nor does the `ret` read what was written further down.
    assert_eq!(found(-8, &[]), Some([(0, 4)].into()));
}

#[test]
fn an_impossible_pop_proves_nothing() {
    for fixed in [4, -6, -260] {
        assert_eq!(solved(&[depth(fixed, &[(0, 1)])], &[], &[]), None);
    }
    // No unknown callee, and the stack is still not back.
    assert_eq!(solved(&[depth(-4, &[])], &[], &[]), None);
    // Two returns that disagree.
    assert_eq!(solved(&[depth(-8, &[(0, 1)]), depth(-4, &[(0, 1)])], &[], &[]), None);
}

#[test]
fn a_join_compares_the_calls_of_both_paths() {
    let rest = depth(-28, &[(0, 2), (1, 1)]).minus(&depth(-20, &[(0, 1), (1, 1)]));
    assert_eq!(rest, depth(-8, &[(0, 1)]));
}
