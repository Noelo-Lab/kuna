use super::super::lowbits::{Attempts, Space, READINGS};
use super::*;

fn random_nodes(arena: &mut Arena, rng: &mut Rng, leaves: usize, count: usize) -> Vec<ExprId> {
    let mut pool: Vec<ExprId> = (0..leaves).map(|_| arena.leaf()).collect();
    for _ in 0..count {
        let recent = pool.len() - 6;
        let near = pool[recent + rng.below(6) as usize];
        let any = pool[rng.below(pool.len() as u64) as usize];
        let next = match rng.below(6) {
            0 => {
                let constant = arena.constant([1, 3, 0xf0, u64::MAX - 1][rng.below(4) as usize]);
                arena.bin(BinOp::And, near, constant)
            }
            1 => arena.not(near),
            2 => arena.scaled(near, [2, 3, u64::MAX][rng.below(3) as usize]),
            3 => arena.bin(BinOp::Add, near, any),
            4 => arena.bin(BinOp::Mul, near, any),
            _ => arena.bin(BinOp::Xor, near, any),
        };
        pool.push(next);
    }
    pool.split_off(leaves)
}

#[test]
fn a_kept_attempt_gives_the_forms_and_the_steps_of_a_repeated_one() {
    let mut rng = Rng(0x51c3_0e97_d64a_82bf);
    let (mut failed, mut found) = (0, 0);
    for round in 0..200usize {
        let mask = [0xff, 0xffff_ffff][round % 2];
        let mut arena = Arena::new(mask);
        let nodes = random_nodes(&mut arena, &mut rng, 20, 60);
        for reading in READINGS {
            let mut repeated = Space::new(mask, reading);
            let mut kept = Attempts::new(mask, reading);
            for &e in nodes.iter().rev().chain(nodes.iter().rev()) {
                let (form, steps) = repeated.form_after_a_failure(&arena, e);
                assert_eq!(kept.form_or_start_over(&arena, e), form);
                assert_eq!(kept.steps_left(), steps);
                failed += usize::from(form.is_none());
                found += usize::from(form.is_some());
            }
        }
    }
    assert!(
        failed > 1_000 && found > 1_000,
        "{failed} failed, {found} found"
    );
}

#[test]
fn a_long_rejected_tree_is_kept_until_something_it_read_changes() {
    let mut s = Sample::new(4, 4);
    let long = (0..12).fold("a".to_string(), |inner, _| format!("(({inner}) * b + c)"));
    let or = s.build(&format!("{long} | d"));
    let and = s.build(&format!("{long} & d"));
    let sum = s.op(CPUI_INT_ADD, &[or, and]);
    let reader = s.op(CPUI_INT_MULT, &[or, and]);
    let vars = s.vars.clone();
    let mut rule = RuleMba::new("analysis");
    let rejected = |rule: &RuleMba, s: &Sample| {
        rule.unchanged
            .work_of_a_rejected_tree(&s.fd, sum, Method::Plain)
    };
    assert_eq!(rejected(&rule, &s), None);
    assert_eq!(check(&mut s.fd, &mut rule, sum, &vars), None);
    let work = s.fd.kuna_mba_work.get();
    let kept = rejected(&rule, &s).expect("a kept rejection");
    assert_eq!(check(&mut s.fd, &mut rule, sum, &vars), None);
    assert_eq!(s.fd.kuna_mba_work.get(), work + kept as u64);

    let reader = s.fd.vbank().get(reader).unwrap().get_def().unwrap();
    s.fd.op_destroy(reader);
    assert_eq!(rejected(&rule, &s), None);
    check(&mut s.fd, &mut rule, sum, &vars).expect("a simplification");
}
